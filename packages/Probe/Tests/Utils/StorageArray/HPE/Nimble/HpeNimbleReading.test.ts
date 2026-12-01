import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import HpeNimbleOtlpBuilder, {
  BuiltHpeNimbleResource,
} from "../../../../../Utils/StorageArray/HPE/Nimble/HpeNimbleOtlpBuilder";
import {
  HpeNimbleAlarm,
  HpeNimbleArrayPerf,
  HpeNimbleController,
  HpeNimbleDisk,
  HpeNimbleGroupReading,
  HpeNimbleHost,
  HpeNimblePool,
  HpeNimblePort,
  HpeNimbleReplicationPartner,
  HpeNimbleShelf,
  HpeNimbleVolume,
  aggregateArrayPerformance,
  countVolumesByInitiatorGroup,
  parseNimbleOsVersion,
  readAlarm,
  readController,
  readDisk,
  readFibreChannelPort,
  readGroupAndCapacity,
  readHost,
  readNetworkInterface,
  readPool,
  readReplicationPartner,
  readShelf,
  readVolume,
  sanitizeGroupIdentifier,
} from "../../../../../Utils/StorageArray/HPE/Nimble/HpeNimbleReading";
import {
  HPE_NIMBLE_ENDPOINTS,
  HPE_NIMBLE_METRICS,
} from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";

describe("HpeNimbleReading pure parsers", () => {
  test("sanitizeGroupIdentifier and parseNimbleOsVersion normalize identifiers and versions", () => {
    expect(sanitizeGroupIdentifier("  AF-209999  ", "g1", "name")).toBe(
      "AF-209999",
    );
    expect(sanitizeGroupIdentifier(null, "g1", "alletra / prod #1")).toBe(
      "alletra-prod-1",
    );
    expect(sanitizeGroupIdentifier(null, "group-01", "   ")).toBe("group-01");
    expect(sanitizeGroupIdentifier(null, null, null)).toBeNull();

    expect(parseNimbleOsVersion("6.1.2.100-1048292-opt")).toBe("6.1.2.100");
    expect(parseNimbleOsVersion("5.3.1")).toBe("5.3.1");
    expect(parseNimbleOsVersion(null)).toBeNull();
  });

  test("readGroupAndCapacity computes capacity, snapshot space, and DRR from group or member arrays", () => {
    const parsed: ReturnType<typeof readGroupAndCapacity> =
      readGroupAndCapacity(
        [
          {
            id: "grp-1",
            name: "alletra6030-prod",
            version_current: "6.1.2.100-1048292-opt",
            usable_capacity_bytes: 1000,
            compressed_vol_usage_bytes: 300,
            compressed_snap_usage_bytes: 100,
            compression_ratio: 2.5,
            dedupe_ratio: 1.6,
          },
        ],
        [
          {
            name: "member-2",
            serial: "AF-200002",
            role: "member",
            model: "Alletra 6030",
          },
          {
            name: "member-1",
            serial: "AF-200001",
            role: "leader",
            extended_model: "Alletra 6030-2F",
          },
        ],
      );

    expect(parsed?.identity).toMatchObject({
      identifier: "AF-200001",
      name: "alletra6030-prod",
      model: "Alletra 6030-2F",
      osVersion: "6.1.2.100",
      arrayCount: 2,
    });
    expect(parsed?.capacity).toMatchObject({
      totalBytes: 1000,
      usedBytes: 400,
      freeBytes: 600,
      snapshotUsedBytes: 100,
      usedPercent: 40,
      compressionRatio: 2.5,
      dedupeRatio: 1.6,
      dataReductionRatio: 4,
    });
  });

  test("readVolume, aggregateArrayPerformance and countVolumesByInitiatorGroup compute IOPS-weighted latency", () => {
    const v1: HpeNimbleVolume | null = readVolume({
      name: "vol-a",
      pool_name: "default",
      size: 1024, // 1 GiB
      vol_usage_compressed_bytes: 200_000_000,
      snap_usage_compressed_bytes: 50_000_000,
      online: true,
      thinly_provisioned: true,
      dedupe_enabled: true,
      access_control_records: [{ initiator_group_name: "esxi-01" }],
      avg_stats_last_5mins: {
        read_iops: 1000,
        write_iops: 100,
        read_throughput: 10_000_000,
        write_throughput: 1_000_000,
        read_latency: 500,
        write_latency: 1000,
      },
    });
    const v2: HpeNimbleVolume | null = readVolume({
      name: "vol-b",
      pool_name: "default",
      size: 2048,
      vol_usage_compressed_bytes: 400_000_000,
      online: true,
      access_control_records: [{ initiator_group_name: "esxi-01" }],
      avg_stats_last_5mins: {
        read_iops: 3000,
        write_iops: 300,
        read_throughput: 30_000_000,
        write_throughput: 3_000_000,
        read_latency: 2500,
        write_latency: 5000,
      },
    });

    expect(v1).toMatchObject({
      name: "vol-a",
      capacityBytes: 1024 * 1024 * 1024,
      usedBytes: 250_000_000,
      provisioningType: "Thin · Dedup",
    });

    const perf: HpeNimbleArrayPerf | null = aggregateArrayPerformance([
      v1!,
      v2!,
    ]);
    // Weighted read latency: (1000*500 + 3000*2500) / 4000 = 2000
    expect(perf?.readLatencyUsec).toBeCloseTo(2000, 1);
    // Weighted write latency: (100*1000 + 300*5000) / 400 = 4000
    expect(perf?.writeLatencyUsec).toBeCloseTo(4000, 1);
    expect(perf?.readIops).toBe(4000);
    expect(perf?.writeIops).toBe(400);
    expect(perf?.readBytesPerSec).toBe(40_000_000);

    const igCounts: Map<string, number> = countVolumesByInitiatorGroup([
      v1!,
      v2!,
    ]);
    expect(igCounts.get("esxi-01")).toBe(2);
  });

  test("readPool, readHost, readController, readDisk, readShelf, ports, partners and alarms parse realistic records", () => {
    const pool: HpeNimblePool | null = readPool({
      name: "default",
      capacity: 10_000,
      usage: 8_500,
      vol_count: 4,
      all_flash: true,
      dedupe_enabled: true,
    });
    expect(pool).toMatchObject({
      name: "default",
      usedPercent: 85,
      volumeCount: 4,
      allFlash: true,
    });

    const host: HpeNimbleHost | null = readHost(
      {
        name: "esxi-01",
        access_protocol: "fc",
        fc_initiators: [{ wwpn: "a" }, { wwpn: "b" }],
      },
      new Map([["esxi-01", 3]]),
    );
    expect(host).toMatchObject({
      name: "esxi-01",
      protocol: "FC",
      initiatorCount: 2,
      volumeCount: 3,
    });

    const ctrl: HpeNimbleController | null = readController(
      {
        name: "B",
        array_name: "arr-1",
        state: "standby",
        power_status: "power_failed",
        fan_status: "fan_okay",
        temp_status: "temperature_okay",
        temperature_sensors: [{ current_value: 38 }, { current_value: 52 }],
      },
      false,
    );
    expect(ctrl).toMatchObject({
      name: "Controller B",
      status: "failed",
      isUnhealthy: true,
      temperatureCelsius: 52,
    });

    const disk: HpeNimbleDisk | null = readDisk(
      {
        slot: 4,
        shelf_location: "Head",
        type: "ssd",
        state: "in use",
        raid_state: "resynchronizing",
        temperature: 34,
      },
      false,
    );
    expect(disk).toMatchObject({
      name: "Head Slot 4",
      status: "resynchronizing",
      isUnhealthy: true,
      diskType: "SSD",
      temperatureCelsius: 34,
    });

    const shelf: HpeNimbleShelf | null = readShelf(
      {
        shelf_serial: "SH-99",
        chassis_type: "expansion",
        status: "OK",
        psu_overall_status: "failed",
        fan_overall_status: "ok",
        temp_overall_status: "ok",
        ctrlrs: [{ ctrlr_sensors: [{ current_value: 31 }] }],
      },
      false,
    );
    expect(shelf).toMatchObject({
      name: "Shelf SH-99",
      status: "failed",
      isUnhealthy: true,
      temperatureCelsius: 31,
    });

    // Unconfigured down NIC must NOT trigger offline alert; configured down NIC MUST.
    const unusedNic: HpeNimblePort | null = readNetworkInterface(
      {
        name: "eth3c",
        controller_name: "A",
        nic_type: "data",
        link_status: "link_status_down",
        ip_list: [],
        is_present: true,
      },
      false,
    );
    expect(unusedNic).toMatchObject({
      inUse: false,
      status: "unused",
      isOffline: false,
    });

    const downNic: HpeNimblePort | null = readNetworkInterface(
      {
        name: "eth1a",
        controller_name: "A",
        nic_type: "data",
        link_status: "link_status_down",
        link_speed: "link_speed_25000M",
        ip_list: [{ ip: "10.0.1.5" }],
        is_present: true,
      },
      false,
    );
    expect(downNic).toMatchObject({
      inUse: true,
      status: "down",
      isOffline: true,
      speedBytesPerSec: 25000 * 125_000,
    });

    const fcDown: HpeNimblePort | null = readFibreChannelPort(
      {
        name: "fc1a",
        controller_name: "A",
        online: true,
        link_info: {
          operational_status: "operational_status_link_down",
          link_speed: "link_speed_32G",
        },
      },
      false,
    );
    expect(fcDown).toMatchObject({
      protocol: "FC",
      inUse: true,
      isOffline: true,
      speedBytesPerSec: 32 * 125_000_000,
    });

    const partner: HpeNimbleReplicationPartner | null = readReplicationPartner({
      name: "dr-01",
      hostname: "dr.example.com",
      is_alive: true,
      paused: true,
    });
    expect(partner).toMatchObject({
      name: "dr-01",
      status: "paused",
      isUnhealthy: true,
      paused: true,
    });

    const critAlarm: HpeNimbleAlarm | null = readAlarm({
      id: "1",
      status: "open",
      severity: "critical",
      activity: "Fan failed",
    });
    expect(critAlarm).toMatchObject({ id: "1", severity: "critical" });
    expect(
      readAlarm({
        id: "2",
        status: "open",
        severity: "info",
        activity: "Info",
      }),
    ).toBeNull();
    expect(
      readAlarm({
        id: "3",
        status: "open",
        severity: "critical",
        ack_time: 1700000000,
        activity: "Acked",
      }),
    ).toBeNull();
  });

  test("HpeNimbleOtlpBuilder trims volumes then disks when payload exceeds maxPayloadBytes", () => {
    const reading: HpeNimbleGroupReading = {
      identity: {
        identifier: "AF-999999",
        groupId: "g1",
        serialNumber: "AF-999999",
        name: "big-group",
        model: "Alletra 6030",
        osVersion: "6.1.2",
        arrayCount: 1,
      },
      capacity: {
        totalBytes: 1000,
        usedBytes: 500,
        freeBytes: 500,
        snapshotUsedBytes: 100,
        usedPercent: 50,
        dataReductionRatio: 4,
        compressionRatio: 2,
        dedupeRatio: 2,
      },
      pools: [],
      volumes: Array.from({ length: 80 }, (_unused: unknown, i: number) => {
        return readVolume({
          name: `vol-${i}`,
          size: 1024,
          vol_usage_compressed_bytes: 1000,
          avg_stats_last_5mins: { read_iops: 10, write_iops: 5 },
        })!;
      }),
      hosts: [],
      controllers: [],
      disks: Array.from({ length: 40 }, (_unused: unknown, i: number) => {
        return readDisk({ slot: i, type: "ssd", state: "in use" }, false)!;
      }),
      shelves: [],
      ports: [],
      replicationPartners: [],
      alarms: [],
      arrayPerf: null,
      listedEndpoints: [
        HPE_NIMBLE_ENDPOINTS.array,
        HPE_NIMBLE_ENDPOINTS.volumes,
        HPE_NIMBLE_ENDPOINTS.disks,
      ],
    };

    const built: BuiltHpeNimbleResource = HpeNimbleOtlpBuilder.build({
      reading,
      timeMs: Date.UTC(2026, 11, 1, 11, 0, 0),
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
    expect(metricNames).toContain(HPE_NIMBLE_METRICS.arrayInfo);
    expect(metricNames).not.toContain(HPE_NIMBLE_METRICS.volumeInfo);
  });
});
