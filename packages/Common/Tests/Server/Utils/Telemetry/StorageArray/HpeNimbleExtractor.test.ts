import { describe, expect, test } from "@jest/globals";
import { JSONArray, JSONObject } from "../../../../../Types/JSON";
import StorageArrayResourceKind from "../../../../../Types/StorageArray/StorageArrayResourceKind";
import StorageSystem from "../../../../../Types/StorageArray/StorageSystem";
import {
  HPE_NIMBLE_ENDPOINTS,
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
  HpeNimbleKind,
} from "../../../../../Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";
import { getHpeNimbleOsName } from "../../../../../Server/Utils/Telemetry/StorageArray/HPE/HpeNimbleExtractor";
import {
  StorageArrayHealthStatus,
  StorageArrayResourceBufferEntry,
  StorageArraySnapshotBufferEntry,
  StorageArraySnapshotDerivedExtras,
  bufferStorageArraySnapshotMetric,
  deriveStorageArrayCountsByKind,
  deriveStorageArraySnapshotExtras,
  getStorageArrayResourceRows,
} from "../../../../../Server/Utils/Telemetry/StorageArraySnapshotScan";

const L: typeof HPE_NIMBLE_LABELS = HPE_NIMBLE_LABELS;
const M: typeof HPE_NIMBLE_METRICS = HPE_NIMBLE_METRICS;
const ARRAY_ID: string = "AF-209999";

function attrs(map: Record<string, string>): JSONArray {
  return Object.entries(map).map(
    ([key, value]: [string, string]): JSONObject => {
      return { key, value: { stringValue: value } };
    },
  );
}

function dp(
  value: number,
  labels: Record<string, string> = {},
  timeUnixNano: string = "1764580000000000000",
): JSONObject {
  return {
    timeUnixNano,
    asDouble: value,
    attributes: attrs(labels),
  };
}

function scan(
  series: Array<{
    name: string;
    value: number;
    labels?: Record<string, string>;
  }>,
): {
  rows: Array<StorageArrayResourceBufferEntry>;
  extras: StorageArraySnapshotDerivedExtras;
  counts: Record<string, number> | null;
} {
  const resourceBuffer: Map<
    string,
    Map<string, StorageArrayResourceBufferEntry>
  > = new Map();
  const arrayBuffer: Map<string, StorageArraySnapshotBufferEntry> = new Map();

  for (const s of series) {
    bufferStorageArraySnapshotMetric({
      arrayIdStr: ARRAY_ID,
      metricName: s.name,
      datapoint: dp(s.value, s.labels || {}),
      resourceBuffer,
      arrayBuffer,
      declaredStorageSystem: StorageSystem.HpeNimble,
    });
  }

  const snap: StorageArraySnapshotBufferEntry | undefined =
    arrayBuffer.get(ARRAY_ID);
  const folded: Array<StorageArrayResourceBufferEntry> = Array.from(
    resourceBuffer.get(ARRAY_ID)?.values() || [],
  );
  const rows: Array<StorageArrayResourceBufferEntry> =
    getStorageArrayResourceRows(folded, snap);
  return {
    rows,
    extras: deriveStorageArraySnapshotExtras(rows, snap),
    counts: deriveStorageArrayCountsByKind(rows, snap),
  };
}

describe("getHpeNimbleOsName", () => {
  test.each([
    ["Alletra 6030", "6.1.2.100", "HPE Alletra OS"],
    ["HPE Alletra 5010", "6.1.1.0", "HPE Alletra OS"],
    ["AF60", "5.3.1.200", "HPE Nimble OS"],
    ["HF40", "5.2.1.700", "HPE Nimble OS"],
    ["CS3000", "5.0.10.0", "HPE Nimble OS"],
  ])(
    "model=%s version=%s -> %s",
    (model: string, version: string, expected: string) => {
      expect(getHpeNimbleOsName(model, version)).toBe(expected);
    },
  );
});

describe("HpeNimbleExtractor", () => {
  test("extracts array identity, capacity, data reduction, alarms and all resource kinds", () => {
    const TiB: number = 1024 * 1024 * 1024 * 1024;
    const result: ReturnType<typeof scan> = scan([
      {
        name: M.arrayInfo,
        value: 1,
        labels: {
          [L.groupId]: "0a00000000000004d3000000000000000000000001",
          [L.serialNumber]: ARRAY_ID,
          [L.arrayName]: "alletra6030-prod",
          [L.model]: "Alletra 6030",
          [L.osVersion]: "6.1.2.100",
          [L.arrayCount]: "1",
        },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.array },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.pools },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.volumes },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.hosts },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.controllers },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.disks },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.shelves },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.ports },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: {
          [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.replicationPartners,
        },
      },
      { name: M.arrayCapacityBytes, value: 80 * TiB },
      { name: M.arrayUsedBytes, value: 32 * TiB },
      { name: M.arrayFreeBytes, value: 48 * TiB },
      { name: M.arrayUsedPercent, value: 40 },
      { name: M.arrayDataReductionRatio, value: 4.5 },
      {
        name: M.alarmOpen,
        value: 1,
        labels: {
          [L.alarmId]: "al-1",
          [L.severity]: "critical",
          [L.objectName]: "Controller B",
          [L.description]: "Power supply 2 failed",
        },
      },
      {
        name: M.alarmOpen,
        value: 1,
        labels: {
          [L.alarmId]: "al-2",
          [L.severity]: "warning",
          [L.objectName]: "default",
          [L.description]: "Pool approaching warning threshold",
        },
      },
      // Pool
      {
        name: M.poolInfo,
        value: 1,
        labels: {
          [L.pool]: "default",
          [L.status]: "online",
          [L.allFlash]: "true",
          [L.dedupeEnabled]: "true",
        },
      },
      {
        name: M.poolTotalBytes,
        value: 80 * TiB,
        labels: { [L.pool]: "default" },
      },
      {
        name: M.poolUsedBytes,
        value: 32 * TiB,
        labels: { [L.pool]: "default" },
      },
      { name: M.poolVolumes, value: 12, labels: { [L.pool]: "default" } },
      // Volume
      {
        name: M.volumeInfo,
        value: 1,
        labels: {
          [L.volume]: "sql-prod-01",
          [L.pool]: "default",
          [L.status]: "online",
          [L.provisioningType]: "Thin · Dedup",
          [L.serialNumber]: "a1b2c3d4",
          [L.perfPolicy]: "SQL Server",
        },
      },
      {
        name: M.volumeCapacityBytes,
        value: 2 * TiB,
        labels: { [L.volume]: "sql-prod-01" },
      },
      {
        name: M.volumeUsedBytes,
        value: 512 * 1024 * 1024 * 1024,
        labels: { [L.volume]: "sql-prod-01" },
      },
      {
        name: M.volumeDataReductionRatio,
        value: 4.8,
        labels: { [L.volume]: "sql-prod-01" },
      },
      {
        name: M.volumeReadLatency,
        value: 420,
        labels: { [L.volume]: "sql-prod-01" },
      },
      {
        name: M.volumeWriteLatency,
        value: 610,
        labels: { [L.volume]: "sql-prod-01" },
      },
      {
        name: M.volumeReadIops,
        value: 2200,
        labels: { [L.volume]: "sql-prod-01" },
      },
      {
        name: M.volumeWriteIops,
        value: 1100,
        labels: { [L.volume]: "sql-prod-01" },
      },
      {
        name: M.volumeReadThroughput,
        value: 120_000_000,
        labels: { [L.volume]: "sql-prod-01" },
      },
      {
        name: M.volumeWriteThroughput,
        value: 60_000_000,
        labels: { [L.volume]: "sql-prod-01" },
      },
      // Host (Initiator Group)
      {
        name: M.hostInfo,
        value: 1,
        labels: {
          [L.host]: "esxi-cluster",
          [L.protocol]: "FC",
          [L.status]: "online",
        },
      },
      {
        name: M.hostInitiators,
        value: 8,
        labels: { [L.host]: "esxi-cluster" },
      },
      { name: M.hostVolumes, value: 5, labels: { [L.host]: "esxi-cluster" } },
      // Controller
      {
        name: M.controllerInfo,
        value: 1,
        labels: {
          [L.component]: "Controller A",
          [L.arrayName]: "alletra6030-prod",
          [L.status]: "active",
          [L.statusDetail]: "Active",
          [L.model]: "Alletra 6030",
          [L.osVersion]: "6.1.2.100",
        },
      },
      {
        name: M.controllerTemperatureCelsius,
        value: 44,
        labels: {
          [L.component]: "Controller A",
          [L.arrayName]: "alletra6030-prod",
        },
      },
      // Disk
      {
        name: M.diskInfo,
        value: 1,
        labels: {
          [L.component]: "Head Slot 3",
          [L.arrayName]: "alletra6030-prod",
          [L.status]: "failed",
          [L.statusDetail]: "RAID: faulty",
          [L.diskType]: "SSD",
          [L.model]: "MZILT3T8HBLS",
          [L.firmware]: "4P01",
          [L.position]: "Head Slot 3",
        },
      },
      {
        name: M.diskCapacityBytes,
        value: 3_840_000_000_000,
        labels: { [L.component]: "Head Slot 3" },
      },
      {
        name: M.diskTemperatureCelsius,
        value: 35,
        labels: { [L.component]: "Head Slot 3" },
      },
      // Shelf
      {
        name: M.shelfInfo,
        value: 1,
        labels: {
          [L.component]: "Shelf SH-001",
          [L.arrayName]: "alletra6030-prod",
          [L.status]: "online",
          [L.statusDetail]: "head",
          [L.model]: "ES4",
        },
      },
      {
        name: M.shelfTemperatureCelsius,
        value: 29,
        labels: { [L.component]: "Shelf SH-001" },
      },
      // Port
      {
        name: M.portInfo,
        value: 1,
        labels: {
          [L.component]: "A:eth1a",
          [L.arrayName]: "alletra6030-prod",
          [L.status]: "up",
          [L.protocol]: "Ethernet",
          [L.portType]: "data",
          [L.inUse]: "true",
        },
      },
      {
        name: M.portSpeedBytes,
        value: 1_250_000_000,
        labels: { [L.component]: "A:eth1a" },
      },
      // Replication partner
      {
        name: M.partnerInfo,
        value: 1,
        labels: {
          [L.partner]: "dr-alletra-02",
          [L.status]: "unreachable",
          [L.statusDetail]: "Keepalive timed out",
          [L.target]: "dr-alletra.example.com",
          [L.partnerType]: "group",
          [L.paused]: "false",
        },
      },
    ]);

    expect(result.extras).toMatchObject({
      storageSystem: StorageSystem.HpeNimble,
      systemId: ARRAY_ID,
      reportedName: "alletra6030-prod",
      osName: "HPE Alletra OS",
      osVersion: "6.1.2.100",
      capacityBytes: 80 * TiB,
      usedBytes: 32 * TiB,
      capacityUsedPercent: 40,
      dataReductionRatio: 4.5,
      openAlertCount: 2,
      criticalAlertCount: 1,
      warningAlertCount: 1,
      unhealthyHardwareCount: 1,
      healthStatus: StorageArrayHealthStatus.Critical,
    });

    expect(result.counts).toEqual({
      [StorageArrayResourceKind.Controller]: 1,
      [StorageArrayResourceKind.Drive]: 1,
      [StorageArrayResourceKind.Hardware]: 1,
      [StorageArrayResourceKind.Host]: 1,
      [StorageArrayResourceKind.NetworkInterface]: 1,
      [HpeNimbleKind.Pool]: 1,
      [HpeNimbleKind.ReplicationPartner]: 1,
      [StorageArrayResourceKind.Volume]: 1,
    });

    const byKind: Map<string, StorageArrayResourceBufferEntry> = new Map(
      result.rows.map((row: StorageArrayResourceBufferEntry) => {
        return [row.kind, row];
      }),
    );

    expect(byKind.get(HpeNimbleKind.Pool)).toMatchObject({
      externalId: "default",
      status: "online",
      componentType: "All-Flash · Dedup",
      capacityBytes: 80 * TiB,
      usedBytes: 32 * TiB,
      details: { volumes: 12 },
    });

    expect(byKind.get(StorageArrayResourceKind.Volume)).toMatchObject({
      externalId: "sql-prod-01",
      status: "online",
      groupName: "default",
      componentType: "Thin · Dedup",
      dataReductionRatio: 4.8,
      readLatencyUsec: 420,
      writeLatencyUsec: 610,
      readIops: 2200,
      writeIops: 1100,
      details: { serialNumber: "a1b2c3d4", perfPolicy: "SQL Server" },
    });

    expect(byKind.get(StorageArrayResourceKind.Host)).toMatchObject({
      externalId: "esxi-cluster",
      componentType: "FC",
      connectionCount: 8,
      details: { volumes: 5 },
    });

    expect(byKind.get(StorageArrayResourceKind.Controller)).toMatchObject({
      externalId: "Controller A",
      status: "active",
      statusDetail: "Active",
      temperatureCelsius: 44,
    });

    expect(byKind.get(StorageArrayResourceKind.Drive)).toMatchObject({
      externalId: "Head Slot 3",
      status: "failed",
      statusDetail: "RAID: faulty",
      temperatureCelsius: 35,
    });

    expect(byKind.get(StorageArrayResourceKind.Hardware)).toMatchObject({
      externalId: "Shelf SH-001",
      componentType: "Shelf",
      status: "online",
      temperatureCelsius: 29,
    });

    expect(byKind.get(HpeNimbleKind.ReplicationPartner)).toMatchObject({
      externalId: "dr-alletra-02",
      status: "unreachable",
      statusDetail: "Keepalive timed out",
      groupName: "dr-alletra.example.com",
      componentType: "group",
      details: { paused: "No" },
    });
  });

  test("marks healthy group Ok when hardware is healthy and zero alarms are open", () => {
    const result: ReturnType<typeof scan> = scan([
      {
        name: M.arrayInfo,
        value: 1,
        labels: {
          [L.serialNumber]: "AF-100001",
          [L.arrayName]: "nimble-healthy",
          [L.model]: "AF60",
          [L.osVersion]: "5.3.1.200",
        },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.array },
      },
      {
        name: M.inventoryListed,
        value: 1,
        labels: { [L.scrapeEndpoint]: HPE_NIMBLE_ENDPOINTS.controllers },
      },
      {
        name: M.controllerInfo,
        value: 1,
        labels: { [L.component]: "Controller A", [L.status]: "active" },
      },
      {
        name: M.controllerInfo,
        value: 1,
        labels: { [L.component]: "Controller B", [L.status]: "standby" },
      },
    ]);

    expect(result.extras).toMatchObject({
      osName: "HPE Nimble OS",
      openAlertCount: 0,
      unhealthyHardwareCount: 0,
      healthStatus: StorageArrayHealthStatus.Ok,
    });
  });
});
