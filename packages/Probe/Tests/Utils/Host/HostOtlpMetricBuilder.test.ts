import HostOtlpMetricBuilder, {
  HostOtlpBuildResult,
} from "../../../Utils/Host/HostOtlpMetricBuilder";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import { JSONObject } from "Common/Types/JSON";
import { describe, expect, test } from "@jest/globals";

describe("HostOtlpMetricBuilder", () => {
  test("builds standard OTLP host, process, systemd, windows service, and hardware metrics", () => {
    const result: HostOtlpBuildResult = HostOtlpMetricBuilder.build({
      hostIdentifier: "prod-web-01",
      collectedAtMs: 1_750_000_000_000,
      protocol: HostCollectionProtocol.SSH,
      osType: "linux",
      osDescription: "Ubuntu 24.04.1 LTS",
      osVersion: "24.04",
      arch: "x86_64",
      ipAddresses: ["10.0.1.10"],
      cpuCores: 8,
      cpuUtilization: {
        user: 0.35,
        system: 0.15,
        idle: 0.45,
        wait: 0.05,
      },
      memory: {
        totalBytes: 16 * 1024 * 1024 * 1024,
        usedBytes: 8 * 1024 * 1024 * 1024,
        freeBytes: 4 * 1024 * 1024 * 1024,
        cachedBytes: 3 * 1024 * 1024 * 1024,
        bufferedBytes: 1 * 1024 * 1024 * 1024,
      },
      swap: {
        usedBytes: 512 * 1024 * 1024,
        freeBytes: 1536 * 1024 * 1024,
      },
      loadAverage: {
        m1: 1.5,
        m5: 1.2,
        m15: 0.9,
      },
      uptimeSeconds: 86_400,
      filesystems: [
        {
          mountpoint: "/",
          device: "/dev/nvme0n1p1",
          fsType: "ext4",
          totalBytes: 100_000_000_000,
          usedBytes: 40_000_000_000,
          freeBytes: 60_000_000_000,
          inodesUsed: 200_000,
          inodesFree: 800_000,
        },
      ],
      networkInterfaces: [
        {
          device: "eth0",
          receiveBytes: 123_456_789,
          transmitBytes: 98_765_432,
          startTimeMs: 1_749_999_000_000,
        },
      ],
      disks: [
        {
          device: "nvme0n1",
          readBytes: 500_000,
          writeBytes: 900_000,
          startTimeMs: 1_749_999_000_000,
        },
      ],
      processCountsByStatus: {
        running: 2,
        sleeping: 148,
      },
      processes: [
        {
          pid: "1234",
          executableName: "nginx",
          command: "nginx: worker process",
          owner: "www-data",
          cpuUtilization: 0.12,
          memoryRssBytes: 64 * 1024 * 1024,
        },
      ],
      systemdUnits: [
        { name: "nginx.service", activeState: "active" },
        { name: "backup.service", activeState: "failed" },
      ],
      windowsServices: [
        { name: "W3SVC", statusCode: 4, startupMode: "auto_start" },
      ],
      hardwareMetrics: [
        {
          name: "hw.temperature",
          unit: "Cel",
          value: 42,
          attributes: { "hw.id": "inlet" },
        },
      ],
    });

    // 1 host resource + 1 process resource + 2 systemd unit resources = 4
    expect(result.resourceCount).toBe(4);
    expect(result.datapointCount).toBeGreaterThan(20);

    const hostResource: JSONObject = result.resourceMetrics[0] as JSONObject;
    const scopeMetrics: JSONObject = (
      hostResource["scopeMetrics"] as Array<JSONObject>
    )[0]!;
    const metrics: Array<JSONObject> = scopeMetrics[
      "metrics"
    ] as Array<JSONObject>;
    const metricNames: Array<string> = metrics.map((m: JSONObject) => {
      return m["name"] as string;
    });

    expect(metricNames).toEqual(
      expect.arrayContaining([
        "system.cpu.logical.count",
        "system.cpu.utilization",
        "system.memory.usage",
        "system.memory.utilization",
        "system.paging.usage",
        "system.cpu.load_average.1m",
        "system.cpu.load_average.5m",
        "system.cpu.load_average.15m",
        "system.uptime",
        "system.filesystem.utilization",
        "system.filesystem.usage",
        "system.filesystem.inodes.usage",
        "system.network.io",
        "system.disk.io",
        "system.processes.count",
        "windows.service.status",
        "hw.temperature",
      ]),
    );

    // Sum of system.memory.usage datapoints equals exact totalBytes for Telemetry ingest.
    const memUsage: JSONObject = metrics.find((m: JSONObject) => {
      return m["name"] === "system.memory.usage";
    })!;
    const memDps: Array<JSONObject> = (memUsage["gauge"] as JSONObject)[
      "dataPoints"
    ] as Array<JSONObject>;
    const memSum: number = memDps.reduce(
      (acc: number, dp: JSONObject): number => {
        return acc + Number(dp["asDouble"]);
      },
      0,
    );
    expect(memSum).toBe(16 * 1024 * 1024 * 1024);

    // Active systemd unit emits active=1 AND failed=0 so alerts resolve cleanly.
    const nginxUnitResource: JSONObject = result
      .resourceMetrics[2] as JSONObject;
    const nginxMetrics: JSONObject = (
      (nginxUnitResource["scopeMetrics"] as Array<JSONObject>)[0]![
        "metrics"
      ] as Array<JSONObject>
    )[0]!;
    expect(nginxMetrics["name"]).toBe("systemd.unit.state");
    const nginxDps: Array<JSONObject> = (nginxMetrics["gauge"] as JSONObject)[
      "dataPoints"
    ] as Array<JSONObject>;
    expect(nginxDps).toHaveLength(2);

    // Failed systemd unit emits only failed=1.
    const failedUnitResource: JSONObject = result
      .resourceMetrics[3] as JSONObject;
    const failedMetrics: JSONObject = (
      (failedUnitResource["scopeMetrics"] as Array<JSONObject>)[0]![
        "metrics"
      ] as Array<JSONObject>
    )[0]!;
    const failedDps: Array<JSONObject> = (failedMetrics["gauge"] as JSONObject)[
      "dataPoints"
    ] as Array<JSONObject>;
    expect(failedDps).toHaveLength(1);
    expect(failedDps[0]!["asDouble"]).toBe(1);
  });
});
