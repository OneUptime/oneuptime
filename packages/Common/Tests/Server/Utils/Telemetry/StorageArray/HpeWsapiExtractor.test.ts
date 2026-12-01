import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "../../../../../Types/JSON";
import {
  StorageArrayResourceBufferEntry,
  StorageArraySnapshotBufferEntry,
} from "../../../../../Server/Utils/Telemetry/StorageArray/StorageArrayExtractor";
import { getHpeWsapiOsName } from "../../../../../Server/Utils/Telemetry/StorageArray/HPE/HpeWsapiExtractor";
import {
  bufferStorageArraySnapshotMetric,
  deriveStorageArrayCountsByKind,
  deriveStorageArraySnapshotExtras,
  getStorageArrayResourceRows,
} from "../../../../../Server/Utils/Telemetry/StorageArraySnapshotScan";
import {
  HPE_WSAPI_ENDPOINTS,
  HPE_WSAPI_LABELS,
  HPE_WSAPI_METRICS,
  HpeWsapiKind,
} from "../../../../../Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";
import StorageArrayResourceKind from "../../../../../Types/StorageArray/StorageArrayResourceKind";
import StorageSystem from "../../../../../Types/StorageArray/StorageSystem";

const ARRAY_ID: string = "4UW0012345";

function makeDatapoint(
  value: number,
  attributes: Record<string, string> = {},
): JSONObject {
  return {
    asDouble: value,
    attributes: Object.entries(attributes).map(
      ([key, val]: [string, string]): JSONObject => {
        return { key, value: { stringValue: val } };
      },
    ),
  };
}

function feed(
  points: Array<{
    metricName: string;
    value: number;
    attributes?: Record<string, string>;
  }>,
): {
  snapshot: StorageArraySnapshotBufferEntry | undefined;
  rows: Array<StorageArrayResourceBufferEntry>;
  extras: ReturnType<typeof deriveStorageArraySnapshotExtras>;
  counts: Record<string, number> | null;
} {
  const arrayBuffer: Map<string, StorageArraySnapshotBufferEntry> = new Map();
  const resourceBuffer: Map<
    string,
    Map<string, StorageArrayResourceBufferEntry>
  > = new Map();

  for (const point of points) {
    bufferStorageArraySnapshotMetric({
      arrayIdStr: ARRAY_ID,
      metricName: point.metricName,
      datapoint: makeDatapoint(point.value, point.attributes),
      resourceBuffer,
      arrayBuffer,
      declaredStorageSystem: StorageSystem.Hpe3par,
    });
  }

  const snapshot: StorageArraySnapshotBufferEntry | undefined =
    arrayBuffer.get(ARRAY_ID);
  const rows: Array<StorageArrayResourceBufferEntry> =
    getStorageArrayResourceRows(
      Array.from(resourceBuffer.get(ARRAY_ID)?.values() || []),
      snapshot,
    );
  return {
    snapshot,
    rows,
    extras: deriveStorageArraySnapshotExtras(rows, snapshot),
    counts: deriveStorageArrayCountsByKind(rows, snapshot),
  };
}

describe("getHpeWsapiOsName", () => {
  test.each([
    ["HPE Alletra 9040", "9.5.12.5", "HPE Alletra OS"],
    ["HPE_Alletra_MP", "10.3.0", "HPE Alletra OS"],
    ["HPE Primera 650", "4.5.1.14", "HPE Primera OS"],
    ["HPE_3PAR 8400", "3.3.1.410", "HPE 3PAR OS"],
    ["", "9.5.0", "HPE Alletra OS"],
    ["", "4.5.0", "HPE Primera OS"],
    ["", "3.3.1", "HPE 3PAR OS"],
  ])(
    "model=%p version=%p -> %p",
    (model: string, version: string, expected: string) => {
      expect(getHpeWsapiOsName(model, version)).toBe(expected);
    },
  );
});

describe("HpeWsapiExtractor", () => {
  test("extracts array identity, capacity, data reduction, alerts and all resource kinds", () => {
    const L: typeof HPE_WSAPI_LABELS = HPE_WSAPI_LABELS;
    const M: typeof HPE_WSAPI_METRICS = HPE_WSAPI_METRICS;
    const E: typeof HPE_WSAPI_ENDPOINTS = HPE_WSAPI_ENDPOINTS;

    const result: ReturnType<typeof feed> = feed([
      {
        metricName: M.arrayInfo,
        value: 1,
        attributes: {
          [L.arrayName]: "alletra-prod-01",
          [L.serialNumber]: ARRAY_ID,
          [L.model]: "HPE Alletra 9040",
          [L.systemVersion]: "9.5.12.5",
        },
      },
      ...[
        E.array,
        E.cpgs,
        E.volumes,
        E.hosts,
        E.nodes,
        E.disks,
        E.ports,
        E.remoteCopyGroups,
      ].map((endpoint: string) => {
        return {
          metricName: M.inventoryListed,
          value: 1,
          attributes: { [L.scrapeEndpoint]: endpoint },
        };
      }),
      {
        metricName: M.arrayCapacityBytes,
        value: 100 * 1024 * 1024 * 1024 * 1024,
      },
      { metricName: M.arrayFreeBytes, value: 55 * 1024 * 1024 * 1024 * 1024 },
      { metricName: M.arrayUsedBytes, value: 45 * 1024 * 1024 * 1024 * 1024 },
      { metricName: M.arrayUsedPercent, value: 45 },
      { metricName: M.arrayDataReductionRatio, value: 3.6 },
      {
        metricName: M.alertOpen,
        value: 1,
        attributes: {
          [L.alertId]: "101",
          [L.severity]: "critical",
          [L.description]: "Drive 0:1:4 failed",
          [L.component]: "pd:4",
        },
      },
      {
        metricName: M.alertOpen,
        value: 1,
        attributes: {
          [L.alertId]: "102",
          [L.severity]: "warning",
          [L.description]: "CPG approaching warning limit",
        },
      },
      {
        metricName: M.cpgInfo,
        value: 1,
        attributes: {
          [L.cpg]: "SSD_r6",
          [L.status]: "normal",
          [L.raidType]: "RAID 6",
          [L.diskType]: "SSD",
          [L.domain]: "prod",
        },
      },
      {
        metricName: M.cpgTotalBytes,
        value: 15_000_000_000_000,
        attributes: { [L.cpg]: "SSD_r6" },
      },
      {
        metricName: M.cpgGrowthLimitBytes,
        value: 20_000_000_000_000,
        attributes: { [L.cpg]: "SSD_r6" },
      },
      {
        metricName: M.cpgUsedBytes,
        value: 12_000_000_000_000,
        attributes: { [L.cpg]: "SSD_r6" },
      },
      {
        metricName: M.cpgVolumes,
        value: 8,
        attributes: { [L.cpg]: "SSD_r6" },
      },
      {
        metricName: M.volumeInfo,
        value: 1,
        attributes: {
          [L.volume]: "db-prod-01",
          [L.cpg]: "SSD_r6",
          [L.provisioningType]: "dedup",
          [L.status]: "normal",
          [L.wwn]: "60002AC000000000000000010002B3F4",
        },
      },
      {
        metricName: M.volumeCapacityBytes,
        value: 1_099_511_627_776,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.volumeUsedBytes,
        value: 400_000_000_000,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.volumeDataReductionRatio,
        value: 4.1,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.volumeReadLatency,
        value: 350,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.volumeWriteLatency,
        value: 520,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.volumeReadIops,
        value: 1200,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.volumeWriteIops,
        value: 800,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.volumeReadThroughput,
        value: 96_000_000,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.volumeWriteThroughput,
        value: 64_000_000,
        attributes: { [L.volume]: "db-prod-01" },
      },
      {
        metricName: M.hostInfo,
        value: 1,
        attributes: {
          [L.host]: "esxi-01",
          [L.status]: "ok",
          [L.persona]: "VMware",
          [L.domain]: "prod",
          [L.os]: "ESXi 8.0",
        },
      },
      {
        metricName: M.hostActivePaths,
        value: 4,
        attributes: { [L.host]: "esxi-01" },
      },
      {
        metricName: M.hostVluns,
        value: 6,
        attributes: { [L.host]: "esxi-01" },
      },
      {
        metricName: M.nodeInfo,
        value: 1,
        attributes: {
          [L.component]: "Node 0",
          [L.status]: "online",
          [L.isMaster]: "true",
          [L.model]: "HPE Alletra 9040",
          [L.systemVersion]: "9.5.12.5",
        },
      },
      {
        metricName: M.nodeCpuPercent,
        value: 34.5,
        attributes: { [L.component]: "Node 0" },
      },
      {
        metricName: M.diskInfo,
        value: 1,
        attributes: {
          [L.component]: "0:1:4",
          [L.status]: "failed",
          [L.diskType]: "SSD",
          [L.model]: "VO003840JWZJL",
          [L.firmware]: "3P02",
          [L.position]: "0:1:4",
          [L.manufacturer]: "HPE",
        },
      },
      {
        metricName: M.diskCapacityBytes,
        value: 3_840_000_000_000,
        attributes: { [L.component]: "0:1:4" },
      },
      {
        metricName: M.diskTemperatureCelsius,
        value: 32,
        attributes: { [L.component]: "0:1:4" },
      },
      {
        metricName: M.portInfo,
        value: 1,
        attributes: {
          [L.component]: "0:1:1",
          [L.protocol]: "FC",
          [L.portType]: "host",
          [L.status]: "ready",
          [L.mode]: "target",
          [L.inUse]: "true",
        },
      },
      {
        metricName: M.portSpeedBytes,
        value: 4_000_000_000,
        attributes: { [L.component]: "0:1:1" },
      },
      {
        metricName: M.portReadThroughput,
        value: 100_000_000,
        attributes: { [L.component]: "0:1:1" },
      },
      {
        metricName: M.portWriteThroughput,
        value: 50_000_000,
        attributes: { [L.component]: "0:1:1" },
      },
      {
        metricName: M.rcgInfo,
        value: 1,
        attributes: {
          [L.rcg]: "rcg-dr-prod",
          [L.status]: "started",
          [L.syncStatus]: "synced",
          [L.mode]: "sync",
          [L.role]: "primary",
          [L.target]: "alletra-dr-01",
        },
      },
      {
        metricName: M.rcgVolumes,
        value: 3,
        attributes: { [L.rcg]: "rcg-dr-prod" },
      },
    ]);

    expect(result.extras).toMatchObject({
      storageSystem: StorageSystem.Hpe3par,
      systemId: ARRAY_ID,
      reportedName: "alletra-prod-01",
      osName: "HPE Alletra OS",
      osVersion: "9.5.12.5",
      capacityBytes: 100 * 1024 * 1024 * 1024 * 1024,
      usedBytes: 45 * 1024 * 1024 * 1024 * 1024,
      capacityUsedPercent: 45,
      dataReductionRatio: 3.6,
      openAlertCount: 2,
      criticalAlertCount: 1,
      warningAlertCount: 1,
    });

    expect(result.counts).toEqual({
      [StorageArrayResourceKind.Controller]: 1,
      [HpeWsapiKind.Cpg]: 1,
      [StorageArrayResourceKind.Drive]: 1,
      [StorageArrayResourceKind.Host]: 1,
      [StorageArrayResourceKind.NetworkInterface]: 1,
      [HpeWsapiKind.RemoteCopyGroup]: 1,
      [StorageArrayResourceKind.Volume]: 1,
    });

    const byKind: Map<string, StorageArrayResourceBufferEntry> = new Map(
      result.rows.map(
        (
          row: StorageArrayResourceBufferEntry,
        ): [string, StorageArrayResourceBufferEntry] => {
          return [row.kind, row];
        },
      ),
    );

    expect(byKind.get(HpeWsapiKind.Cpg)).toMatchObject({
      externalId: "SSD_r6",
      status: "normal",
      groupName: "prod",
      componentType: "RAID 6 · SSD",
      capacityBytes: 20_000_000_000_000,
      usedBytes: 12_000_000_000_000,
      details: {
        allocatedBytes: 15_000_000_000_000,
        growthLimitBytes: 20_000_000_000_000,
        volumes: 8,
      },
    });

    expect(byKind.get(StorageArrayResourceKind.Volume)).toMatchObject({
      externalId: "db-prod-01",
      status: "normal",
      groupName: "SSD_r6",
      componentType: "dedup",
      capacityBytes: 1_099_511_627_776,
      usedBytes: 400_000_000_000,
      dataReductionRatio: 4.1,
      readLatencyUsec: 350,
      writeLatencyUsec: 520,
      readIops: 1200,
      writeIops: 800,
      readBytesPerSec: 96_000_000,
      writeBytesPerSec: 64_000_000,
      details: { wwn: "60002AC000000000000000010002B3F4" },
    });

    expect(byKind.get(StorageArrayResourceKind.Host)).toMatchObject({
      externalId: "esxi-01",
      status: "ok",
      componentType: "VMware",
      groupName: "prod",
      connectionCount: 4,
      details: { os: "ESXi 8.0", vluns: 6 },
    });

    expect(byKind.get(StorageArrayResourceKind.Controller)).toMatchObject({
      externalId: "Node 0",
      status: "online",
      statusDetail: "Master",
      details: { cpuBusyPercent: 34.5 },
    });

    expect(byKind.get(StorageArrayResourceKind.Drive)).toMatchObject({
      externalId: "0:1:4",
      status: "failed",
      componentType: "SSD",
      model: "VO003840JWZJL",
      firmwareVersion: "3P02",
      capacityBytes: 3_840_000_000_000,
      temperatureCelsius: 32,
    });

    expect(byKind.get(StorageArrayResourceKind.NetworkInterface)).toMatchObject(
      {
        externalId: "0:1:1",
        status: "ready",
        componentType: "FC",
        groupName: "host",
        details: {
          mode: "target",
          inUse: true,
          speedBytesPerSec: 4_000_000_000,
          transmittedBytesPerSec: 100_000_000,
          receivedBytesPerSec: 50_000_000,
        },
      },
    );

    expect(byKind.get(HpeWsapiKind.RemoteCopyGroup)).toMatchObject({
      externalId: "rcg-dr-prod",
      status: "started",
      statusDetail: "sync",
      componentType: "primary",
      groupName: "alletra-dr-01",
      details: { syncStatus: "synced", volumes: 3 },
    });
  });

  test("preserves degraded/offline/failed statuses for hardware, CPGs and Remote Copy groups", () => {
    const L: typeof HPE_WSAPI_LABELS = HPE_WSAPI_LABELS;
    const M: typeof HPE_WSAPI_METRICS = HPE_WSAPI_METRICS;

    const result: ReturnType<typeof feed> = feed([
      {
        metricName: M.nodeInfo,
        value: 1,
        attributes: { [L.component]: "Node 1", [L.status]: "offline" },
      },
      {
        metricName: M.portInfo,
        value: 1,
        attributes: { [L.component]: "1:2:1", [L.status]: "loss_sync" },
      },
      {
        metricName: M.cpgInfo,
        value: 1,
        attributes: { [L.cpg]: "SAS_r5", [L.status]: "degraded" },
      },
      {
        metricName: M.rcgInfo,
        value: 1,
        attributes: {
          [L.rcg]: "rcg-broken",
          [L.status]: "failsafe",
          [L.syncStatus]: "not_synced",
        },
      },
    ]);

    const statusOf: (id: string) => string | null | undefined = (
      id: string,
    ): string | null | undefined => {
      return result.rows.find((r: StorageArrayResourceBufferEntry) => {
        return r.externalId === id;
      })?.status;
    };

    expect(statusOf("Node 1")).toBe("offline");
    expect(statusOf("1:2:1")).toBe("loss_sync");
    expect(statusOf("SAS_r5")).toBe("degraded");
    expect(statusOf("rcg-broken")).toBe("failsafe");
  });
});
