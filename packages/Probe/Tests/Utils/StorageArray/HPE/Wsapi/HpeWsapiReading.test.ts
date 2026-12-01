import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import HpeWsapiOtlpBuilder, {
  BuiltHpeWsapiResource,
} from "../../../../../Utils/StorageArray/HPE/Wsapi/HpeWsapiOtlpBuilder";
import {
  HpeWsapiArrayReading,
  HpeWsapiCapacity,
  HpeWsapiCpg,
  HpeWsapiDisk,
  HpeWsapiNode,
  HpeWsapiPort,
  HpeWsapiRemoteCopyGroup,
  HpeWsapiSystem,
  countVlunsByHost,
  formatPortPos,
  readAlert,
  readCapacity,
  readCpg,
  readCpuStatistics,
  readDisk,
  readHost,
  readNodes,
  readPort,
  readPortStatistics,
  readRemoteCopyGroup,
  readSystem,
  readVlunStatistics,
  readVolume,
  sanitizeArrayIdentifier,
} from "../../../../../Utils/StorageArray/HPE/Wsapi/HpeWsapiReading";
import {
  HPE_WSAPI_ENDPOINTS,
  HPE_WSAPI_METRICS,
} from "Common/Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";

describe("HpeWsapiReading pure parsers", () => {
  test("sanitizeArrayIdentifier trims, strips unsafe characters and falls back cleanly", () => {
    expect(sanitizeArrayIdentifier("  4UW0012345  ", "99", "fallback")).toBe(
      "4UW0012345",
    );
    expect(sanitizeArrayIdentifier("alletra / prod #1", "99", "fallback")).toBe(
      "alletra-prod-1",
    );
    expect(sanitizeArrayIdentifier("   ", "99", "fallback")).toBe("fallback");
    expect(sanitizeArrayIdentifier(null, "99", null)).toBe("99");
    expect(sanitizeArrayIdentifier(null, null, null)).toBeNull();
  });

  test("readSystem parses serial number, model, version, online nodes and capacity fallback", () => {
    const sys: HpeWsapiSystem | null = readSystem({
      id: 99,
      name: "alletra-01",
      serialNumber: "4UW0012345",
      model: "HPE Alletra 9040",
      systemVersion: "9.5.12.5",
      totalNodes: 2,
      masterNode: 0,
      onlineNodes: [0, 1],
      totalCapacityMiB: 1000,
      allocatedCapacityMiB: 400,
      freeCapacityMiB: 600,
      failedCapacityMiB: 10,
    });
    expect(sys).toMatchObject({
      identifier: "4UW0012345",
      name: "alletra-01",
      model: "HPE Alletra 9040",
      systemVersion: "9.5.12.5",
      totalNodes: 2,
      masterNode: 0,
      onlineNodes: [0, 1],
    });
    expect(readSystem({})).toBeNull();
  });

  test("readCapacity filters out FLT_MAX sentinel and non-positive efficiency ratios", () => {
    const sys: HpeWsapiSystem = readSystem({
      serialNumber: "4UW0012345",
      totalCapacityMiB: 100,
      allocatedCapacityMiB: 50,
      freeCapacityMiB: 50,
      failedCapacityMiB: 0,
    })!;

    const sentinel: HpeWsapiCapacity = readCapacity(
      {
        allCapacity: {
          totalMiB: 1000,
          allocated: { totalAllocatedMiB: 400 },
          freeMiB: 600,
          failedCapacityMiB: 0,
          capacityEfficiency: {
            dataReduction: 3.4028234663852886e38,
            compaction: 0,
            deduplication: -1,
            compression: 1.5,
          },
        },
      },
      sys,
    );

    expect(sentinel.usedPercent).toBeCloseTo(40, 2);
    expect(sentinel.dataReductionRatio).toBeNull();
    expect(sentinel.compactionRatio).toBeNull();

    const healthy: HpeWsapiCapacity = readCapacity(
      {
        allCapacity: {
          totalMiB: 1000,
          allocated: { totalAllocatedMiB: 250 },
          freeMiB: 750,
          failedCapacityMiB: 0,
          capacityEfficiency: {
            dataReduction: 3.8,
            compaction: 2.2,
          },
        },
      },
      sys,
    );
    expect(healthy.dataReductionRatio).toBe(3.8);
    expect(healthy.compactionRatio).toBe(2.2);
  });

  test("readNodes synthesizes controller nodes from /system when /nodes is unavailable on older 3PAR OS", () => {
    const sys: HpeWsapiSystem = readSystem({
      serialNumber: "3PAR-8400",
      model: "HPE_3PAR 8400",
      systemVersion: "3.2.2.742",
      totalNodes: 4,
      masterNode: 0,
      onlineNodes: [0, 1, 2],
    })!;

    const synthesized: Array<HpeWsapiNode> = readNodes(null, sys, new Map());
    expect(synthesized).toHaveLength(4);
    expect(synthesized[0]).toMatchObject({
      name: "Node 0",
      isMaster: true,
      isOffline: false,
      status: "online",
    });
    expect(synthesized[3]).toMatchObject({
      name: "Node 3",
      isMaster: false,
      isOffline: true,
      status: "offline",
    });
  });

  test("readPort excludes Free ports from inUse/offline triggering while flagging configured non-ready ports", () => {
    expect(formatPortPos({ node: 0, slot: 1, cardPort: 2 })).toBe("0:1:2");

    const freePort: HpeWsapiPort | null = readPort(
      {
        portPos: { node: 0, slot: 2, cardPort: 1 },
        type: 3,
        linkState: 5,
        protocol: 1,
      },
      new Map(),
    );
    expect(freePort?.inUse).toBe(false);
    expect(freePort?.isOffline).toBe(false);

    const hostPortDown: HpeWsapiPort | null = readPort(
      {
        portPos: { node: 1, slot: 1, cardPort: 1 },
        type: 1,
        linkState: 5,
        protocol: 1,
      },
      new Map(),
    );
    expect(hostPortDown?.inUse).toBe(true);
    expect(hostPortDown?.isOffline).toBe(true);

    const hostPortReady: HpeWsapiPort | null = readPort(
      {
        portPos: { node: 0, slot: 1, cardPort: 1 },
        type: 1,
        linkState: 4,
        protocol: 1,
      },
      new Map(),
    );
    expect(hostPortReady?.inUse).toBe(true);
    expect(hostPortReady?.isOffline).toBe(false);
  });

  test("readAlert keeps only unacknowledged Minor-or-worse alerts", () => {
    expect(
      readAlert({
        id: 1,
        state: 1,
        severity: 2,
        component: "pd:1",
        message: "Drive failed",
      }),
    ).toMatchObject({ severity: "critical", description: "Drive failed" });

    expect(
      readAlert({
        id: 2,
        state: 1,
        severity: 4,
        component: "cpg:a",
        message: "Warning limit",
      }),
    ).toMatchObject({ severity: "warning" });

    // Fixed alert (state=3) -> ignored
    expect(
      readAlert({ id: 3, state: 3, severity: 2, message: "Fixed" }),
    ).toBeNull();
    // Informational alert (severity=6) -> ignored
    expect(
      readAlert({ id: 4, state: 1, severity: 6, message: "Info" }),
    ).toBeNull();
  });

  test("readVlunStatistics computes IOPS-weighted array latency and aggregates per-volume rows", () => {
    const stats: ReturnType<typeof readVlunStatistics> = readVlunStatistics({
      members: [
        {
          vvName: "vol-a",
          IO: { read: 1000, write: 100 },
          KBytes: { read: 10_000, write: 1_000 },
          serviceTimeMS: { read: 0.5, write: 1.0 },
        },
        {
          vvName: "vol-b",
          IO: { read: 3000, write: 300 },
          KBytes: { read: 30_000, write: 3_000 },
          serviceTimeMS: { read: 2.5, write: 5.0 },
        },
      ],
    });

    // Weighted read latency: (1000*500 + 3000*2500) / 4000 = 2000 usec
    expect(stats.arrayPerf?.readLatencyUsec).toBeCloseTo(2000, 1);
    // Weighted write latency: (100*1000 + 300*5000) / 400 = 4000 usec
    expect(stats.arrayPerf?.writeLatencyUsec).toBeCloseTo(4000, 1);
    expect(stats.arrayPerf?.readIops).toBe(4000);
    expect(stats.arrayPerf?.writeIops).toBe(400);
    expect(stats.byVolume.get("vol-a")?.readLatencyUsec).toBeCloseTo(500, 1);
    expect(stats.byVolume.get("vol-b")?.writeBytesPerSec).toBe(3_000 * 1024);
  });

  test("readCpg, readVolume, readHost, readDisk, readRemoteCopyGroup, readPortStatistics and readCpuStatistics parse realistic records", () => {
    const cpg: HpeWsapiCpg | null = readCpg({
      name: "SSD_r6",
      state: 2,
      UsrUsage: { totalMiB: 1000, usedMiB: 800 },
      SDGrowth: {
        LDLayout: { RAIDType: 4, diskPatterns: [{ diskType: 3 }] },
        limitMiB: 1000,
      },
    });
    expect(cpg).toMatchObject({
      name: "SSD_r6",
      isNotNormal: true,
      usedPercent: 80,
      raidType: "RAID6",
      diskType: "SSD",
    });

    const vlunCounts: Map<string, number> = countVlunsByHost([
      { hostname: "esxi-01" },
      { hostname: "esxi-01" },
    ]);
    expect(
      readHost(
        {
          name: "esxi-01",
          persona: 11,
          FCPaths: [
            { wwn: "1", portPos: { node: 0, slot: 1, cardPort: 1 } },
            { wwn: "2", portPos: { node: 1, slot: 1, cardPort: 1 } },
            { wwn: "3" },
          ],
        },
        vlunCounts,
      ),
    ).toMatchObject({
      name: "esxi-01",
      activePaths: 2,
      vlunCount: 2,
    });

    expect(
      readVolume(
        {
          name: "vol-1",
          sizeMiB: 1024,
          userSpace: { usedMiB: 256 },
          provisioningType: 6,
          userCPG: "SSD_r6",
          state: 1,
        },
        new Map(),
      ),
    ).toMatchObject({
      name: "vol-1",
      cpg: "SSD_r6",
      provisioningType: "Dedup (TDVV)",
    });

    const disk: HpeWsapiDisk | null = readDisk({
      id: 5,
      position: "0:1:5",
      type: 3,
      state: 3,
      totalSizeMiB: 1000,
      temperature: 39,
    });
    expect(disk).toMatchObject({
      name: "PD 5",
      position: "0:1:5",
      isUnhealthy: true,
      temperatureCelsius: 39,
    });

    const rcg: HpeWsapiRemoteCopyGroup | null = readRemoteCopyGroup({
      name: "rcg-1",
      role: 1,
      state: 5,
      targets: [{ targetName: "dr-array", mode: 2, state: 5, syncStatus: 4 }],
      volumes: [{ volumeName: "vol-1" }],
    });
    expect(rcg).toMatchObject({
      name: "rcg-1",
      isNotHealthy: true,
      volumeCount: 1,
    });

    const portPerf: Map<string, unknown> = readPortStatistics({
      members: [
        {
          portPos: { node: 0, slot: 1, cardPort: 1 },
          IO: { total: 500 },
          KBytes: { read: 100, write: 200 },
          busyPct: 12.5,
        },
      ],
    });
    expect(portPerf.get("0:1:1")).toMatchObject({
      iops: 500,
      busyPercent: 12.5,
    });

    const cpu: ReturnType<typeof readCpuStatistics> = readCpuStatistics({
      members: [
        { node: 0, totalPct: 22 },
        { node: 1, totalPct: 55 },
      ],
    });
    expect(cpu.peakCpuPercent).toBe(55);
    expect(cpu.byNode.get("1")).toBe(55);
  });

  test("HpeWsapiOtlpBuilder trims volume then disk series when payload exceeds maxPayloadBytes", () => {
    const sys: HpeWsapiSystem = readSystem({
      serialNumber: "4UW9999999",
      name: "big-array",
      model: "HPE Alletra 9040",
      systemVersion: "9.5.0",
      totalCapacityMiB: 1000,
      allocatedCapacityMiB: 500,
      freeCapacityMiB: 500,
    })!;
    const reading: HpeWsapiArrayReading = {
      system: sys,
      wsapiVersion: "1.9.5",
      capacity: readCapacity(null, sys),
      cpgs: [],
      volumes: Array.from({ length: 120 }, (_v: unknown, i: number) => {
        return readVolume(
          {
            name: `vol-${i}`,
            sizeMiB: 1024,
            userSpace: { usedMiB: 512 },
            state: 1,
          },
          new Map(),
        )!;
      }),
      hosts: [],
      nodes: [],
      disks: Array.from({ length: 80 }, (_v: unknown, i: number) => {
        return readDisk({
          id: i,
          position: `0:0:${i}`,
          type: 3,
          state: 1,
          totalSizeMiB: 1000,
        })!;
      }),
      ports: [],
      remoteCopyGroups: [],
      alerts: [],
      arrayPerf: null,
      peakCpuPercent: null,
      isPerformanceCollected: false,
      listedEndpoints: [
        HPE_WSAPI_ENDPOINTS.array,
        HPE_WSAPI_ENDPOINTS.volumes,
        HPE_WSAPI_ENDPOINTS.disks,
      ],
    };

    const built: BuiltHpeWsapiResource = HpeWsapiOtlpBuilder.build({
      reading,
      timeMs: Date.UTC(2026, 11, 1, 10, 0, 0),
      scopeVersion: "1.0.0",
      maxPayloadBytes: 4096,
    });

    expect(built.droppedKinds).toContain("volumes");
    const metricNames: Array<string> = (
      ((built.resourceMetric["scopeMetrics"] as Array<JSONObject>)[0]![
        "metrics"
      ] as Array<JSONObject>) || []
    ).map((m: JSONObject): string => {
      return String(m["name"]);
    });
    expect(metricNames).toContain(HPE_WSAPI_METRICS.arrayInfo);
    expect(metricNames).not.toContain(HPE_WSAPI_METRICS.volumeInfo);
  });
});
