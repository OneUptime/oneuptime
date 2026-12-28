/**
 * @timezone UTC
 */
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
import { cleanup, render } from "@testing-library/react";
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
 * #12428: THE PROXMOX, VMWARE AND IOT OVERVIEWS READ WHAT THEY DRAW.
 *
 * Each overview grouped its metric reads by each series' whole attribute
 * map, so every row of every minute repeated the series' resource
 * attributes - the agent, the exporter, the host it runs on, the cluster -
 * though each page reads one to five of them: a Proxmox series' `id` (and
 * a replication job's guest, source and target), a vCenter object's
 * datacenter, host, datastore and VM, an IoT device's id.
 *
 * Each overview is drawn here from the same raw datapoints twice: answered
 * grouped by each series' whole map, as the pages asked before, and
 * grouped by the keys each page asks for now (MetricAggregateFixture).
 * Every chart and every figure is the same, and no read groups by a whole
 * map any more: the server groups on a few extracted keys rather than the
 * whole map, and streams the rows. The answers are smaller too, by as much
 * as each page's series carry beside the keys it reads - the datapoints'
 * attributes here are the ones each agent sends.
 */

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

const mockFixture: MetricAggregateFixture = new MetricAggregateFixture();

// The page's own record, by its model's name.
const mockItems: Record<string, Record<string, unknown>> = {};

// What each chart drew, by its series' names.
const mockCharts: Array<{ series: string; data: unknown }> = [];

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (args: { modelType: { name: string } }) => {
        return Promise.resolve(mockItems[args.modelType.name] || null);
      },
      getList: () => {
        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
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

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      getFriendlyMessage: (error: unknown): string => {
        return String((error as Error)?.message || error);
      },
    },
  };
});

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
      getLastParamAsString: (): string => {
        return "";
      },
      navigate: (): void => {},
      isOnThisPage: (): boolean => {
        return false;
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
        return new ObjectIDType("10000000-0000-4000-8000-000000012428");
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return {
    __esModule: true,
    default: () => {
      return null;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceActivity/ResourceActivityCards",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/AutoRefreshControl",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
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
      return null;
    },
  };
});

import IoTFleetOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/IoT/View/Index";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import ProxmoxClusterOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/Proxmox/View/Index";
import VMwareVCenterOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/View/Index";

const PAGE_PROPS: PageComponentProps = {} as PageComponentProps;

// Seventy minutes of datapoints, one every 30 seconds, to now.
const STEPS: number = 140;

function series(
  name: string,
  attributes: Record<string, string>,
  value: (step: number) => number,
): Array<RawMetricPoint> {
  const points: Array<RawMetricPoint> = [];

  for (let step: number = 0; step < STEPS; step++) {
    points.push({
      name,
      time: new Date(NOW.getTime() - (STEPS - step) * 30_000 + 5_000),
      value: value(step),
      attributes,
    });
  }

  return points;
}

interface DrawnPage {
  // Each chart as last drawn, by its series' names.
  charts: Record<string, unknown>;
  text: string;
  answered: Array<AnsweredAggregate>;
}

async function draw(
  page: React.ReactElement,
  mode: MetricGroupingMode,
): Promise<DrawnPage> {
  cleanup();
  mockCharts.length = 0;
  mockFixture.mode = mode;
  mockFixture.answered = [];

  render(page);

  for (let round: number = 0; round < 4; round++) {
    await flush();
  }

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

function bytes(drawn: DrawnPage): number {
  return drawn.answered.reduce(
    (total: number, answered: AnsweredAggregate): number => {
      return total + answered.bytes;
    },
    0,
  );
}

// Each read's metric and its grouping, in the order the page asked.
function groupingOf(drawn: DrawnPage): Array<{
  metric: string | undefined;
  groupBy: unknown;
  keys: Array<string> | undefined;
}> {
  return drawn.answered.map((answered: AnsweredAggregate) => {
    return {
      metric: answered.request.query.name,
      groupBy: answered.request.groupBy,
      keys: answered.request.groupByAttributeKeys,
    };
  });
}

/*
 * Draws `page` grouped by whole maps and then by keys, and checks they
 * draw the same from fewer bytes. Returns the page as drawn by keys.
 */
async function expectSameFromFewerBytes(options: {
  page: React.ReactElement;
  label: string;
  charts: number;
  mustRead: RegExp;
  // The most the reads may weigh, as a share of what they weighed before.
  atMost: number;
}): Promise<DrawnPage> {
  const before: DrawnPage = await draw(options.page, "whole-map");
  const now: DrawnPage = await draw(options.page, "as-asked");

  // The page drew something to compare, from the datapoints.
  expect(Object.keys(now.charts)).toHaveLength(options.charts);
  for (const data of Object.values(now.charts)) {
    expect(JSON.stringify(data)).toContain('"y"');
  }
  expect(now.text).toMatch(options.mustRead);

  expect(now.charts).toEqual(before.charts);
  expect(now.text).toEqual(before.text);

  process.stdout.write(
    `\n[${options.label}] ${now.answered.length} metric reads: ${bytes(before)} bytes grouped by whole maps, ${bytes(now)} bytes grouped by keys\n`,
  );
  expect(bytes(now)).toBeLessThan(bytes(before) * options.atMost);

  return now;
}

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
  window.localStorage.clear();
  mockFixture.points = [];
  mockFixture.answered = [];
  mockFixture.mode = "as-asked";
  mockCharts.length = 0;
  for (const key of Object.keys(mockItems)) {
    delete mockItems[key];
  }
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

/*
 * A Proxmox cluster scraped by the agent's pve-exporter: two nodes, a VM
 * and a container, two storages, and two replication jobs. Every series
 * carries what the agent's scrape puts beside its `id`
 * (agents/ProxmoxAgent/otel-collector-config.yaml): the cluster's name, the
 * agent's version, and the prometheus receiver's server and scheme.
 */
function proxmoxPoints(): Array<RawMetricPoint> {
  const scrape: Record<string, string> = {
    "resource.proxmox.cluster.name": "pve-prod",
    "resource.oneuptime.agent.version": "0.165.0",
    "resource.server.address": "pve-exporter",
    "resource.server.port": "9221",
    "resource.url.scheme": "http",
  };
  const withId: (
    id: string,
    extra?: Record<string, string>,
  ) => Record<string, string> = (
    id: string,
    extra?: Record<string, string>,
  ): Record<string, string> => {
    return { ...scrape, id, ...(extra || {}) };
  };

  const points: Array<RawMetricPoint> = [];
  const nodes: Array<[string, number, number]> = [
    ["node/pve1", 16, 64],
    ["node/pve2", 32, 128],
  ];

  nodes.forEach(
    ([id, cores, memoryGiB]: [string, number, number], index: number) => {
      points.push(
        ...series("pve_cpu_usage_ratio", withId(id), (step: number) => {
          return 0.2 + index * 0.35 + ((step * 7 + index) % 9) / 100;
        }),
        ...series("pve_cpu_usage_limit", withId(id), () => {
          return cores;
        }),
        ...series("pve_memory_usage_bytes", withId(id), (step: number) => {
          return (memoryGiB / 2 + ((step * 5) % 7)) * 1024 ** 3;
        }),
        ...series("pve_memory_size_bytes", withId(id), () => {
          return memoryGiB * 1024 ** 3;
        }),
        ...series("pve_network_receive_bytes", withId(id), (step: number) => {
          return 5e10 * (index + 1) + step * 3_000_000 * (index + 1);
        }),
        ...series("pve_network_transmit_bytes", withId(id), (step: number) => {
          return 2e10 * (index + 1) + step * 1_100_000 * (index + 1);
        }),
      );
    },
  );

  for (const [id, index] of [
    ["qemu/100", 0],
    ["lxc/101", 1],
  ] as Array<[string, number]>) {
    points.push(
      ...series("pve_cpu_usage_ratio", withId(id), (step: number) => {
        return 0.1 + ((step + index) % 5) / 20;
      }),
      ...series("pve_cpu_usage_limit", withId(id), () => {
        return 4;
      }),
      ...series("pve_memory_usage_bytes", withId(id), () => {
        return (2 + index) * 1024 ** 3;
      }),
      ...series("pve_disk_usage_bytes", withId(id), () => {
        return (20 + index) * 1024 ** 3;
      }),
      ...series("pve_network_receive_bytes", withId(id), (step: number) => {
        return 1e9 + step * 400_000;
      }),
      ...series("pve_network_transmit_bytes", withId(id), (step: number) => {
        return 3e9 + step * 250_000;
      }),
    );
  }

  for (const [id, index] of [
    ["storage/pve1/local", 0],
    ["storage/pve2/local-lvm", 1],
  ] as Array<[string, number]>) {
    points.push(
      ...series("pve_disk_usage_bytes", withId(id), (step: number) => {
        return (100 + index * 300) * 1024 ** 3 + step * 1024 ** 2;
      }),
    );
  }

  // Two replication jobs; 101-0 has failed twice.
  for (const [jobId, guest, source, target, failed, duration] of [
    ["100-0", "100", "pve1", "pve2", 0, 4.2],
    ["101-0", "101", "pve2", "pve1", 2, 12.5],
  ] as Array<[string, string, string, string, number, number]>) {
    points.push(
      ...series(
        "pve_replication_info",
        withId(jobId, { guest, source, target, type: "local" }),
        () => {
          return 1;
        },
      ),
      ...series(
        "pve_replication_last_sync_timestamp_seconds",
        withId(jobId),
        (step: number) => {
          // Synced every 15 minutes.
          const time: number = NOW.getTime() - (STEPS - step) * 30_000;
          return Math.floor(time / 900_000) * 900;
        },
      ),
      ...series("pve_replication_duration_seconds", withId(jobId), () => {
        return duration;
      }),
      ...series("pve_replication_failed_syncs", withId(jobId), () => {
        return failed;
      }),
    );
  }

  return points;
}

describe("the Proxmox cluster overview", () => {
  beforeEach(() => {
    mockItems["ProxmoxCluster"] = {
      _id: "0193c0de-7777-4aaa-8bbb-000000012428",
      name: "pve-prod",
      otelCollectorStatus: "connected",
      lastSeenAt: NOW,
      nodeCount: 2,
      onlineNodeCount: 2,
      guestCount: 2,
      storageCount: 2,
      guestsWithoutBackupCount: 0,
    };
    mockFixture.points = proxmoxPoints();
  });

  test("its charts, tiles and replication jobs are the same grouped by `id` (and a job's guest, source and target) as by each series' whole map, from fewer bytes", async () => {
    const now: DrawnPage = await expectSameFromFewerBytes({
      page: <ProxmoxClusterOverview {...PAGE_PROPS} />,
      label: "proxmox overview",
      charts: 4,
      mustRead: /101-0/,
      atMost: 0.5,
    });

    const id: Array<string> = ["id"];
    expect(groupingOf(now)).toEqual(
      expect.arrayContaining([
        {
          metric: "pve_replication_info",
          groupBy: undefined,
          keys: ["id", "guest", "source", "target"],
        },
        ...[
          "pve_replication_last_sync_timestamp_seconds",
          "pve_replication_duration_seconds",
          "pve_replication_failed_syncs",
          "pve_cpu_usage_ratio",
          "pve_cpu_usage_limit",
          "pve_memory_usage_bytes",
          "pve_memory_size_bytes",
          "pve_disk_usage_bytes",
          "pve_network_receive_bytes",
          "pve_network_transmit_bytes",
        ].map((metric: string) => {
          return { metric, groupBy: undefined, keys: id };
        }),
      ]),
    );
    for (const read of groupingOf(now)) {
      expect(read.groupBy).toBeUndefined();
    }
  });
});

/*
 * A vCenter: two hosts, two datastores and ten VMs, each object's series
 * carrying what the agent sends (agents/VMwareAgent/otel-collector-config
 * .yaml): the vcenter receiver's attributes of the object - its datacenter,
 * cluster, host, resource pool - and the agent's vCenter name and version.
 */
function vmwarePoints(): Array<RawMetricPoint> {
  const agent: Record<string, string> = {
    "resource.vmware.vcenter.name": "prod-vcenter",
    "resource.oneuptime.agent.version": "0.165.1",
    "resource.vcenter.datacenter.name": "dc1",
  };
  const receiver: Record<string, string> = {
    ...agent,
    "resource.vcenter.cluster.name": "cluster-a",
  };

  const points: Array<RawMetricPoint> = [];

  [
    ["esx01.lab.internal", 48_000, 262_144],
    ["esx02.lab.internal", 96_000, 524_288],
  ].forEach(
    ([host, cpuMhz, memoryMiB]: Array<string | number>, index: number) => {
      const attributes: Record<string, string> = {
        ...receiver,
        "resource.vcenter.host.name": host as string,
      };
      points.push(
        ...series(
          "vcenter.host.cpu.utilization",
          attributes,
          (step: number) => {
            return 25 + index * 30 + ((step * 3 + index) % 11);
          },
        ),
        ...series("vcenter.host.cpu.capacity", attributes, () => {
          return cpuMhz as number;
        }),
        ...series("vcenter.host.memory.usage", attributes, (step: number) => {
          return (memoryMiB as number) / 2 + ((step * 17) % 1024);
        }),
        ...series("vcenter.host.memory.capacity", attributes, () => {
          return memoryMiB as number;
        }),
        ...series(
          "vcenter.host.memory.utilization",
          attributes,
          (step: number) => {
            return 50 + ((step * 17) % 1024) / ((memoryMiB as number) / 100);
          },
        ),
      );
    },
  );

  [
    ["ds-ssd-01", 4],
    ["ds-nfs-02", 16],
  ].forEach(
    ([datastore, capacityTiB]: Array<string | number>, index: number) => {
      const attributes: Record<string, string> = {
        ...agent,
        "resource.vcenter.datastore.name": datastore as string,
      };
      const capacity: number = (capacityTiB as number) * 1024 ** 4;
      points.push(
        ...series(
          "vcenter.datastore.disk.usage",
          { ...attributes, disk_state: "used" },
          (step: number) => {
            return capacity * (0.4 + index * 0.2) + step * 1024 ** 3;
          },
        ),
        ...series(
          "vcenter.datastore.disk.usage",
          { ...attributes, disk_state: "available" },
          (step: number) => {
            return capacity * (0.6 - index * 0.2) - step * 1024 ** 3;
          },
        ),
        ...series(
          "vcenter.datastore.disk.utilization",
          attributes,
          (step: number) => {
            return (40 +
              index * 20 +
              (step * 1024 ** 3 * 100) / capacity) as number;
          },
        ),
      );
    },
  );

  // Ten VMs, five on each host.
  for (let index: number = 0; index < 10; index++) {
    points.push(
      ...series(
        "vcenter.vm.cpu.readiness",
        {
          ...receiver,
          "resource.vcenter.host.name":
            index % 2 === 0 ? "esx01.lab.internal" : "esx02.lab.internal",
          "resource.vcenter.vm.id": `4210c7a1-9e3b-4f62-b8d5-1a0e6c9f2d${String(index).padStart(2, "0")}`,
          "resource.vcenter.vm.name": `app-${String(index).padStart(2, "0")}`,
          "resource.vcenter.resource_pool.name": "Resources",
          "resource.vcenter.resource_pool.inventory_path":
            "/dc1/host/cluster-a/Resources",
        },
        (step: number) => {
          return 0.5 + (index % 4) + ((step + index) % 4) / 10;
        },
      ),
    );
  }

  return points;
}

describe("the VMware vCenter overview", () => {
  beforeEach(() => {
    mockItems["VMwareVCenter"] = {
      _id: "0193c0de-7777-4aaa-8bbb-000000012428",
      name: "prod-vcenter",
      otelCollectorStatus: "connected",
      lastSeenAt: NOW,
    };
    mockFixture.points = vmwarePoints();
  });

  test("its charts and tiles are the same grouped by the object keys (datacenter, host, datastore, VM) as by each series' whole map, from fewer bytes", async () => {
    const now: DrawnPage = await expectSameFromFewerBytes({
      page: <VMwareVCenterOverview {...PAGE_PROPS} />,
      label: "vmware overview",
      charts: 4,
      mustRead: /Host CPU/,
      /*
       * A host's or a datastore's own attributes are about as many as the
       * five keys; a VM's are twice as many.
       */
      atMost: 0.8,
    });

    const reads: Array<{
      metric: string | undefined;
      groupBy: unknown;
      keys: Array<string> | undefined;
    }> = groupingOf(now);
    expect(reads).toHaveLength(8);
    for (const read of reads) {
      expect(read).toEqual({
        metric: read.metric,
        groupBy: undefined,
        keys: [
          "resource.vcenter.datacenter.name",
          "resource.vcenter.host.name",
          "resource.vcenter.datastore.name",
          "resource.vcenter.vm.id",
          "resource.vcenter.vm.name",
        ],
      });
    }
  });
});

/*
 * A fleet of three soil sensors behind one gateway: dev-a went down ten
 * minutes ago, dev-c reports its id as `device_id`. Every series carries
 * the gateway's attributes and the device's own beside its id.
 */
function iotPoints(): Array<RawMetricPoint> {
  const gateway: Record<string, string> = {
    "resource.iot.fleet.name": "field-sensors",
    "resource.service.name": "oneuptime-iot-gateway",
    "resource.service.version": "0.9.1",
    "resource.gateway.id": "gw-north-1",
    "resource.host.name": "gateway-north-1.farm.internal",
    "firmware.version": "2.3.1",
    "device.model": "SoilSense-3",
    location: "north-field",
  };

  const points: Array<RawMetricPoint> = [];

  [
    [{ "device.id": "dev-a" }, 81, -67],
    [{ "device.id": "dev-b" }, 64, -72],
    [{ device_id: "dev-c" }, 47, -81],
  ].forEach(
    (
      [id, battery, signal]: Array<Record<string, string> | number>,
      index: number,
    ) => {
      const attributes: Record<string, string> = {
        ...gateway,
        ...(id as Record<string, string>),
      };
      points.push(
        ...series("iot_device_up", attributes, (step: number) => {
          return index === 0 && step >= STEPS - 20 ? 0 : 1;
        }),
        ...series("iot_battery_percent", attributes, (step: number) => {
          return (battery as number) - step / 100;
        }),
        ...series("iot_signal_strength_dbm", attributes, (step: number) => {
          return (signal as number) + (step % 3);
        }),
      );
    },
  );

  return points;
}

describe("the IoT fleet overview", () => {
  beforeEach(() => {
    mockItems["IoTFleet"] = {
      _id: "0193c0de-7777-4aaa-8bbb-000000012428",
      name: "field-sensors",
      otelCollectorStatus: "connected",
      lastSeenAt: NOW,
      agentVersion: "0.9.1",
      deviceCount: 10,
      onlineDeviceCount: 9,
    };
    mockFixture.points = iotPoints();
  });

  test("its devices online, battery and signal are the same grouped by the device's id as by each series' whole map, from fewer bytes", async () => {
    const now: DrawnPage = await expectSameFromFewerBytes({
      page: <IoTFleetOverview {...PAGE_PROPS} />,
      label: "iot overview",
      charts: 0,
      // dev-a is down: two of the three devices online.
      mustRead: /2\/3 devices online/,
      atMost: 0.5,
    });

    expect(groupingOf(now)).toEqual(
      ["iot_device_up", "iot_battery_percent", "iot_signal_strength_dbm"].map(
        (metric: string) => {
          return {
            metric,
            groupBy: undefined,
            keys: ["device.id", "device_id"],
          };
        },
      ),
    );
  });
});

describe("the fixture's grouping, as the server groups", () => {
  test("by keys: one row a bucket and combination, each with exactly those keys ('' where a series lacks one); by whole map: a row a series", () => {
    const fixture: MetricAggregateFixture = new MetricAggregateFixture();
    const at: Date = new Date("2026-12-03T11:59:10.000Z");
    fixture.points = [
      {
        name: "m",
        time: at,
        value: 2,
        attributes: { a: "1", b: "x", noise: "p" },
      },
      {
        name: "m",
        time: new Date(at.getTime() + 20_000),
        value: 4,
        attributes: { a: "1", b: "x", noise: "q" },
      },
      { name: "m", time: at, value: 10, attributes: { a: "2", noise: "p" } },
    ];
    const request: AggregateRequestShape = {
      query: { name: "m" },
      aggregationType: "Avg",
      startTimestamp: new Date("2026-12-03T11:00:00.000Z"),
      endTimestamp: NOW,
      groupByAttributeKeys: ["a", "b"],
    };

    expect(fixture.answer(request).data).toEqual([
      {
        timestamp: new Date("2026-12-03T11:59:00.000Z"),
        value: 3,
        attributes: { a: "1", b: "x" },
      },
      {
        timestamp: new Date("2026-12-03T11:59:00.000Z"),
        value: 10,
        attributes: { a: "2", b: "" },
      },
    ]);

    fixture.mode = "whole-map";
    expect(fixture.answer(request).data).toHaveLength(3);

    expect(
      fixture.answer({
        ...request,
        groupByAttributeKeys: ["a"],
        aggregationInterval: "Total",
        aggregationType: "Max",
      }).data,
    ).toHaveLength(3);

    fixture.mode = "as-asked";
    expect(
      fixture.answer({
        ...request,
        groupByAttributeKeys: ["a"],
        aggregationInterval: "Total",
        aggregationType: "Max",
      }).data,
    ).toEqual([
      {
        timestamp: new Date("2026-12-03T11:00:00.000Z"),
        value: 4,
        attributes: { a: "1" },
      },
      {
        timestamp: new Date("2026-12-03T11:00:00.000Z"),
        value: 10,
        attributes: { a: "2" },
      },
    ]);
  });
});
