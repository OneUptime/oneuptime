import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import { JSONArray, JSONObject } from "Common/Types/JSON";

/*
 * Shared OpenTelemetry (OTLP/JSON) host metric builder used by all agentless
 * host collectors on the probe (Linux SSH, Windows WinRM/WMI, SNMP, Redfish).
 *
 * Every emitted metric follows the exact OpenTelemetry hostmetrics / systemd /
 * windows_service / hw semantic conventions read by OneUptime's Host Overview,
 * Processes, Systemd Units, Windows Services, Host Monitors, and Host Alert
 * Templates so an agentless host behaves identically to a collector host.
 */

export const HOST_PROBE_SCOPE_NAME: string = "oneuptime-probe-host";
export const HOST_PROBE_SCOPE_VERSION: string = "1.0.0";

export interface HostCpuUtilizationSnapshot {
  user: number;
  system: number;
  idle: number;
  wait?: number | undefined;
  nice?: number | undefined;
  steal?: number | undefined;
  interrupt?: number | undefined;
}

export interface HostMemorySnapshot {
  totalBytes: number;
  usedBytes: number;
  freeBytes: number;
  cachedBytes?: number | undefined;
  bufferedBytes?: number | undefined;
  slabReclaimableBytes?: number | undefined;
  slabUnreclaimableBytes?: number | undefined;
}

export interface HostSwapSnapshot {
  usedBytes: number;
  freeBytes: number;
  device?: string | undefined;
}

export interface HostLoadAverageSnapshot {
  m1: number;
  m5?: number | undefined;
  m15?: number | undefined;
}

export interface HostFilesystemSnapshot {
  mountpoint: string;
  device: string;
  fsType?: string | undefined;
  totalBytes: number;
  usedBytes: number;
  freeBytes: number;
  inodesUsed?: number | undefined;
  inodesFree?: number | undefined;
}

export interface HostNetworkInterfaceSnapshot {
  device: string;
  receiveBytes: number;
  transmitBytes: number;
  startTimeMs?: number | undefined;
}

export interface HostDiskSnapshot {
  device: string;
  readBytes: number;
  writeBytes: number;
  startTimeMs?: number | undefined;
}

export interface HostProcessSnapshot {
  pid: string;
  executableName: string;
  command?: string | undefined;
  owner?: string | undefined;
  // Fraction of total CPU across all cores in [0, 1].
  cpuUtilization?: number | undefined;
  // Resident memory (RSS) in bytes.
  memoryRssBytes?: number | undefined;
}

export interface HostSystemdUnitSnapshot {
  name: string;
  activeState: string;
}

export interface HostWindowsServiceSnapshot {
  name: string;
  // Win32 SERVICE_STATUS.dwCurrentState (1=stopped, 4=running, 7=paused, ...).
  statusCode: number;
  startupMode?: string | undefined;
}

export interface HostHardwareMetricSnapshot {
  name: string;
  unit?: string | undefined;
  description?: string | undefined;
  value: number;
  attributes?: Record<string, string> | undefined;
}

export interface HostMetricsSnapshot {
  hostIdentifier: string;
  collectedAtMs: number;
  protocol: HostCollectionProtocol;
  osType?: string | undefined;
  osDescription?: string | undefined;
  osVersion?: string | undefined;
  arch?: string | undefined;
  ipAddresses?: Array<string> | undefined;
  cpuCores?: number | undefined;
  cpuUtilization?: HostCpuUtilizationSnapshot | undefined;
  memory?: HostMemorySnapshot | undefined;
  swap?: HostSwapSnapshot | undefined;
  loadAverage?: HostLoadAverageSnapshot | undefined;
  uptimeSeconds?: number | undefined;
  filesystems?: Array<HostFilesystemSnapshot> | undefined;
  networkInterfaces?: Array<HostNetworkInterfaceSnapshot> | undefined;
  disks?: Array<HostDiskSnapshot> | undefined;
  processCountsByStatus?: Record<string, number> | undefined;
  processes?: Array<HostProcessSnapshot> | undefined;
  systemdUnits?: Array<HostSystemdUnitSnapshot> | undefined;
  windowsServices?: Array<HostWindowsServiceSnapshot> | undefined;
  hardwareMetrics?: Array<HostHardwareMetricSnapshot> | undefined;
  extraResourceAttributes?: Record<string, string> | undefined;
}

export interface HostOtlpBuildResult {
  resourceMetrics: JSONArray;
  resourceCount: number;
  datapointCount: number;
}

function byText(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

export function toUnixNanoString(ms: number): string {
  const whole: number = Math.max(0, Math.round(ms));
  return whole === 0 ? "0" : `${whole}000000`;
}

function stringAttr(key: string, value: string): JSONObject {
  return {
    key,
    value: { stringValue: value },
  };
}

function stringArrayAttr(key: string, values: Array<string>): JSONObject {
  return {
    key,
    value: {
      arrayValue: {
        values: values.map((v: string): JSONObject => {
          return { stringValue: v };
        }),
      },
    },
  };
}

function buildAttributes(attrs?: Record<string, string>): Array<JSONObject> {
  if (!attrs) {
    return [];
  }

  return Object.keys(attrs)
    .filter((key: string): boolean => {
      const value: string | undefined = attrs[key];
      return typeof value === "string" && value.length > 0;
    })
    .sort(byText)
    .map((key: string): JSONObject => {
      return stringAttr(key, attrs[key]!);
    });
}

function makeGaugeDatapoint(data: {
  timeUnixNano: string;
  value: number;
  attributes?: Record<string, string> | undefined;
}): JSONObject | null {
  if (!Number.isFinite(data.value)) {
    return null;
  }

  const attrs: Array<JSONObject> = buildAttributes(data.attributes);
  const dp: JSONObject = {
    timeUnixNano: data.timeUnixNano,
    asDouble: data.value,
  };

  if (attrs.length > 0) {
    dp["attributes"] = attrs;
  }

  return dp;
}

function makeCumulativeSumDatapoint(data: {
  timeUnixNano: string;
  startTimeUnixNano: string;
  value: number;
  attributes?: Record<string, string> | undefined;
}): JSONObject | null {
  if (!Number.isFinite(data.value) || data.value < 0) {
    return null;
  }

  const attrs: Array<JSONObject> = buildAttributes(data.attributes);
  const dp: JSONObject = {
    startTimeUnixNano: data.startTimeUnixNano,
    timeUnixNano: data.timeUnixNano,
    asDouble: data.value,
  };

  if (attrs.length > 0) {
    dp["attributes"] = attrs;
  }

  return dp;
}

function makeGaugeMetric(data: {
  name: string;
  unit?: string | undefined;
  description?: string | undefined;
  dataPoints: Array<JSONObject>;
}): JSONObject | null {
  if (data.dataPoints.length === 0) {
    return null;
  }

  const metric: JSONObject = {
    name: data.name,
    gauge: {
      dataPoints: data.dataPoints,
    },
  };

  if (data.unit) {
    metric["unit"] = data.unit;
  }

  if (data.description) {
    metric["description"] = data.description;
  }

  return metric;
}

function makeCumulativeSumMetric(data: {
  name: string;
  unit?: string | undefined;
  description?: string | undefined;
  dataPoints: Array<JSONObject>;
}): JSONObject | null {
  if (data.dataPoints.length === 0) {
    return null;
  }

  const metric: JSONObject = {
    name: data.name,
    sum: {
      dataPoints: data.dataPoints,
      // AGGREGATION_TEMPORALITY_CUMULATIVE
      aggregationTemporality: 2,
      isMonotonic: true,
    },
  };

  if (data.unit) {
    metric["unit"] = data.unit;
  }

  if (data.description) {
    metric["description"] = data.description;
  }

  return metric;
}

function clampRatio(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  return Math.min(1, Math.max(0, value));
}

function buildHostResourceAttributes(
  snapshot: HostMetricsSnapshot,
): Array<JSONObject> {
  const attrs: Map<string, JSONObject> = new Map();

  attrs.set("host.name", stringAttr("host.name", snapshot.hostIdentifier));
  attrs.set(
    "host.collection.protocol",
    stringAttr("host.collection.protocol", snapshot.protocol),
  );

  if (snapshot.osType) {
    attrs.set("os.type", stringAttr("os.type", snapshot.osType.toLowerCase()));
  }

  if (snapshot.osDescription) {
    attrs.set(
      "os.description",
      stringAttr("os.description", snapshot.osDescription),
    );
  }

  if (snapshot.osVersion) {
    attrs.set("os.version", stringAttr("os.version", snapshot.osVersion));
  }

  if (snapshot.arch) {
    attrs.set("host.arch", stringAttr("host.arch", snapshot.arch));
  }

  if (snapshot.ipAddresses && snapshot.ipAddresses.length > 0) {
    const cleanedIps: Array<string> = snapshot.ipAddresses
      .map((ip: string): string => {
        return ip.trim();
      })
      .filter((ip: string): boolean => {
        return ip.length > 0;
      });

    if (cleanedIps.length > 0) {
      attrs.set("host.ip", stringArrayAttr("host.ip", cleanedIps));
    }
  }

  if (snapshot.extraResourceAttributes) {
    for (const [key, value] of Object.entries(
      snapshot.extraResourceAttributes,
    )) {
      if (key && value) {
        attrs.set(key, stringAttr(key, value));
      }
    }
  }

  return Array.from(attrs.keys())
    .sort(byText)
    .map((key: string): JSONObject => {
      return attrs.get(key)!;
    });
}

export default class HostOtlpMetricBuilder {
  public static build(snapshot: HostMetricsSnapshot): HostOtlpBuildResult {
    const timeUnixNano: string = toUnixNanoString(snapshot.collectedAtMs);
    const hostMetrics: Array<JSONObject> = [];
    let datapointCount: number = 0;

    const pushMetric: (metric: JSONObject | null) => void = (
      metric: JSONObject | null,
    ): void => {
      if (!metric) {
        return;
      }

      hostMetrics.push(metric);

      const container: JSONObject | undefined =
        (metric["gauge"] as JSONObject | undefined) ||
        (metric["sum"] as JSONObject | undefined);
      const pts: JSONArray | undefined = container?.["dataPoints"] as
        | JSONArray
        | undefined;

      if (Array.isArray(pts)) {
        datapointCount += pts.length;
      }
    };

    // 1. CPU logical core count
    if (
      typeof snapshot.cpuCores === "number" &&
      Number.isFinite(snapshot.cpuCores) &&
      snapshot.cpuCores > 0
    ) {
      const dp: JSONObject | null = makeGaugeDatapoint({
        timeUnixNano,
        value: Math.round(snapshot.cpuCores),
      });

      if (dp) {
        pushMetric(
          makeGaugeMetric({
            name: "system.cpu.logical.count",
            unit: "{cpu}",
            description: "Number of logical CPUs available to the host.",
            dataPoints: [dp],
          }),
        );
      }
    }

    // 2. CPU utilization by state (each in [0, 1])
    if (snapshot.cpuUtilization) {
      const cpuPoints: Array<JSONObject> = [];
      const states: Array<[string, number | undefined]> = [
        ["user", snapshot.cpuUtilization.user],
        ["system", snapshot.cpuUtilization.system],
        ["idle", snapshot.cpuUtilization.idle],
        ["wait", snapshot.cpuUtilization.wait],
        ["nice", snapshot.cpuUtilization.nice],
        ["steal", snapshot.cpuUtilization.steal],
        ["interrupt", snapshot.cpuUtilization.interrupt],
      ];

      for (const [state, rawValue] of states) {
        if (typeof rawValue !== "number" || !Number.isFinite(rawValue)) {
          continue;
        }

        const dp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: clampRatio(rawValue),
          attributes: { state },
        });

        if (dp) {
          cpuPoints.push(dp);
        }
      }

      pushMetric(
        makeGaugeMetric({
          name: "system.cpu.utilization",
          unit: "1",
          description: "Percentage of CPU time broken down by state.",
          dataPoints: cpuPoints,
        }),
      );
    }

    // 3. Memory usage (bytes, disjoint states summing to totalBytes) + utilization ratios
    if (
      snapshot.memory &&
      Number.isFinite(snapshot.memory.totalBytes) &&
      snapshot.memory.totalBytes > 0
    ) {
      const total: number = snapshot.memory.totalBytes;
      const usagePoints: Array<JSONObject> = [];
      const utilPoints: Array<JSONObject> = [];

      const memStates: Array<[string, number | undefined]> = [
        ["used", snapshot.memory.usedBytes],
        ["free", snapshot.memory.freeBytes],
        ["cached", snapshot.memory.cachedBytes],
        ["buffered", snapshot.memory.bufferedBytes],
        ["slab_reclaimable", snapshot.memory.slabReclaimableBytes],
        ["slab_unreclaimable", snapshot.memory.slabUnreclaimableBytes],
      ];

      for (const [state, rawBytes] of memStates) {
        if (
          typeof rawBytes !== "number" ||
          !Number.isFinite(rawBytes) ||
          rawBytes < 0
        ) {
          continue;
        }

        const bytes: number = Math.round(rawBytes);
        const usageDp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: bytes,
          attributes: { state },
        });
        const utilDp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: clampRatio(bytes / total),
          attributes: { state },
        });

        if (usageDp) {
          usagePoints.push(usageDp);
        }

        if (utilDp) {
          utilPoints.push(utilDp);
        }
      }

      pushMetric(
        makeGaugeMetric({
          name: "system.memory.usage",
          unit: "By",
          description: "Bytes of memory in use by state.",
          dataPoints: usagePoints,
        }),
      );

      pushMetric(
        makeGaugeMetric({
          name: "system.memory.utilization",
          unit: "1",
          description: "Fraction of physical memory in use by state.",
          dataPoints: utilPoints,
        }),
      );
    }

    // 4. Swap / paging usage
    if (
      snapshot.swap &&
      (snapshot.swap.usedBytes > 0 || snapshot.swap.freeBytes > 0)
    ) {
      const swapPoints: Array<JSONObject> = [];
      const swapDevice: string = snapshot.swap.device || "swap";

      const usedDp: JSONObject | null = makeGaugeDatapoint({
        timeUnixNano,
        value: Math.max(0, Math.round(snapshot.swap.usedBytes)),
        attributes: { device: swapDevice, state: "used" },
      });
      const freeDp: JSONObject | null = makeGaugeDatapoint({
        timeUnixNano,
        value: Math.max(0, Math.round(snapshot.swap.freeBytes)),
        attributes: { device: swapDevice, state: "free" },
      });

      if (usedDp) {
        swapPoints.push(usedDp);
      }

      if (freeDp) {
        swapPoints.push(freeDp);
      }

      pushMetric(
        makeGaugeMetric({
          name: "system.paging.usage",
          unit: "By",
          description: "Swap space usage in bytes.",
          dataPoints: swapPoints,
        }),
      );
    }

    // 5. Load averages (1m, 5m, 15m)
    if (snapshot.loadAverage) {
      const loads: Array<[string, number | undefined]> = [
        ["system.cpu.load_average.1m", snapshot.loadAverage.m1],
        ["system.cpu.load_average.5m", snapshot.loadAverage.m5],
        ["system.cpu.load_average.15m", snapshot.loadAverage.m15],
      ];

      for (const [metricName, value] of loads) {
        if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
          continue;
        }

        const dp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value,
        });

        if (dp) {
          pushMetric(
            makeGaugeMetric({
              name: metricName,
              unit: "1",
              dataPoints: [dp],
            }),
          );
        }
      }
    }

    // 6. Uptime
    if (
      typeof snapshot.uptimeSeconds === "number" &&
      Number.isFinite(snapshot.uptimeSeconds) &&
      snapshot.uptimeSeconds >= 0
    ) {
      const dp: JSONObject | null = makeGaugeDatapoint({
        timeUnixNano,
        value: snapshot.uptimeSeconds,
      });

      if (dp) {
        pushMetric(
          makeGaugeMetric({
            name: "system.uptime",
            unit: "s",
            description: "The time the operating system has been running.",
            dataPoints: [dp],
          }),
        );
      }
    }

    // 7. Filesystems (utilization, bytes used/free, inodes used/free)
    if (snapshot.filesystems && snapshot.filesystems.length > 0) {
      const fsUtilPoints: Array<JSONObject> = [];
      const fsUsagePoints: Array<JSONObject> = [];
      const fsInodePoints: Array<JSONObject> = [];

      for (const fs of snapshot.filesystems) {
        const baseAttrs: Record<string, string> = {
          mountpoint: fs.mountpoint,
          device: fs.device,
        };

        if (fs.fsType) {
          baseAttrs["type"] = fs.fsType;
        }

        const effectiveTotal: number =
          fs.totalBytes > 0 ? fs.totalBytes : fs.usedBytes + fs.freeBytes;

        if (effectiveTotal > 0) {
          const utilDp: JSONObject | null = makeGaugeDatapoint({
            timeUnixNano,
            value: clampRatio(fs.usedBytes / effectiveTotal),
            attributes: baseAttrs,
          });

          if (utilDp) {
            fsUtilPoints.push(utilDp);
          }
        }

        const usedDp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: Math.max(0, Math.round(fs.usedBytes)),
          attributes: { ...baseAttrs, state: "used" },
        });
        const freeDp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: Math.max(0, Math.round(fs.freeBytes)),
          attributes: { ...baseAttrs, state: "free" },
        });

        if (usedDp) {
          fsUsagePoints.push(usedDp);
        }

        if (freeDp) {
          fsUsagePoints.push(freeDp);
        }

        if (
          typeof fs.inodesUsed === "number" &&
          typeof fs.inodesFree === "number" &&
          fs.inodesUsed + fs.inodesFree > 0
        ) {
          const iUsedDp: JSONObject | null = makeGaugeDatapoint({
            timeUnixNano,
            value: Math.max(0, Math.round(fs.inodesUsed)),
            attributes: { ...baseAttrs, state: "used" },
          });
          const iFreeDp: JSONObject | null = makeGaugeDatapoint({
            timeUnixNano,
            value: Math.max(0, Math.round(fs.inodesFree)),
            attributes: { ...baseAttrs, state: "free" },
          });

          if (iUsedDp) {
            fsInodePoints.push(iUsedDp);
          }

          if (iFreeDp) {
            fsInodePoints.push(iFreeDp);
          }
        }
      }

      pushMetric(
        makeGaugeMetric({
          name: "system.filesystem.utilization",
          unit: "1",
          description: "Fraction of filesystem space used.",
          dataPoints: fsUtilPoints,
        }),
      );

      pushMetric(
        makeGaugeMetric({
          name: "system.filesystem.usage",
          unit: "By",
          description: "Filesystem bytes used and free.",
          dataPoints: fsUsagePoints,
        }),
      );

      pushMetric(
        makeGaugeMetric({
          name: "system.filesystem.inodes.usage",
          unit: "{inodes}",
          description: "Filesystem inodes used and free.",
          dataPoints: fsInodePoints,
        }),
      );
    }

    // 8. Network I/O (cumulative monotonic bytes per device & direction)
    if (snapshot.networkInterfaces && snapshot.networkInterfaces.length > 0) {
      const netPoints: Array<JSONObject> = [];

      for (const iface of snapshot.networkInterfaces) {
        const startNano: string = toUnixNanoString(
          iface.startTimeMs ?? snapshot.collectedAtMs,
        );

        const rxDp: JSONObject | null = makeCumulativeSumDatapoint({
          timeUnixNano,
          startTimeUnixNano: startNano,
          value: iface.receiveBytes,
          attributes: { device: iface.device, direction: "receive" },
        });
        const txDp: JSONObject | null = makeCumulativeSumDatapoint({
          timeUnixNano,
          startTimeUnixNano: startNano,
          value: iface.transmitBytes,
          attributes: { device: iface.device, direction: "transmit" },
        });

        if (rxDp) {
          netPoints.push(rxDp);
        }

        if (txDp) {
          netPoints.push(txDp);
        }
      }

      pushMetric(
        makeCumulativeSumMetric({
          name: "system.network.io",
          unit: "By",
          description: "Network bytes received and transmitted.",
          dataPoints: netPoints,
        }),
      );
    }

    // 9. Disk I/O (cumulative monotonic bytes per device & direction)
    if (snapshot.disks && snapshot.disks.length > 0) {
      const diskPoints: Array<JSONObject> = [];

      for (const disk of snapshot.disks) {
        const startNano: string = toUnixNanoString(
          disk.startTimeMs ?? snapshot.collectedAtMs,
        );

        const readDp: JSONObject | null = makeCumulativeSumDatapoint({
          timeUnixNano,
          startTimeUnixNano: startNano,
          value: disk.readBytes,
          attributes: { device: disk.device, direction: "read" },
        });
        const writeDp: JSONObject | null = makeCumulativeSumDatapoint({
          timeUnixNano,
          startTimeUnixNano: startNano,
          value: disk.writeBytes,
          attributes: { device: disk.device, direction: "write" },
        });

        if (readDp) {
          diskPoints.push(readDp);
        }

        if (writeDp) {
          diskPoints.push(writeDp);
        }
      }

      pushMetric(
        makeCumulativeSumMetric({
          name: "system.disk.io",
          unit: "By",
          description: "Disk bytes read and written.",
          dataPoints: diskPoints,
        }),
      );
    }

    // 10. Process counts by status
    if (snapshot.processCountsByStatus) {
      const countPoints: Array<JSONObject> = [];

      for (const status of Object.keys(snapshot.processCountsByStatus).sort(
        byText,
      )) {
        const count: number | undefined =
          snapshot.processCountsByStatus[status];

        if (typeof count !== "number" || !Number.isFinite(count) || count < 0) {
          continue;
        }

        const dp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: Math.round(count),
          attributes: { status },
        });

        if (dp) {
          countPoints.push(dp);
        }
      }

      pushMetric(
        makeGaugeMetric({
          name: "system.processes.count",
          unit: "{processes}",
          description: "Number of processes in each status.",
          dataPoints: countPoints,
        }),
      );
    }

    // 11. Windows Services (live on the host resource, matching windowsservicereceiver)
    if (snapshot.windowsServices && snapshot.windowsServices.length > 0) {
      const svcPoints: Array<JSONObject> = [];

      for (const svc of snapshot.windowsServices) {
        const attrs: Record<string, string> = {
          name: svc.name,
        };

        if (svc.startupMode) {
          attrs["startup_mode"] = svc.startupMode;
        }

        const dp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: svc.statusCode,
          attributes: attrs,
        });

        if (dp) {
          svcPoints.push(dp);
        }
      }

      pushMetric(
        makeGaugeMetric({
          name: "windows.service.status",
          unit: "1",
          description: "Win32 Service Control Manager current state (1-7).",
          dataPoints: svcPoints,
        }),
      );
    }

    // 12. Hardware metrics (Redfish BMC: hw.*)
    if (snapshot.hardwareMetrics && snapshot.hardwareMetrics.length > 0) {
      const byName: Map<
        string,
        {
          unit?: string | undefined;
          description?: string | undefined;
          dataPoints: Array<JSONObject>;
        }
      > = new Map();

      for (const hw of snapshot.hardwareMetrics) {
        const dp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: hw.value,
          attributes: hw.attributes,
        });

        if (!dp) {
          continue;
        }

        let bucket:
          | {
              unit?: string | undefined;
              description?: string | undefined;
              dataPoints: Array<JSONObject>;
            }
          | undefined = byName.get(hw.name);

        if (!bucket) {
          bucket = {
            unit: hw.unit,
            description: hw.description,
            dataPoints: [],
          };
          byName.set(hw.name, bucket);
        }

        bucket.dataPoints.push(dp);
      }

      for (const name of Array.from(byName.keys()).sort(byText)) {
        const bucket: {
          unit?: string | undefined;
          description?: string | undefined;
          dataPoints: Array<JSONObject>;
        } = byName.get(name)!;
        pushMetric(
          makeGaugeMetric({
            name,
            unit: bucket.unit,
            description: bucket.description,
            dataPoints: bucket.dataPoints,
          }),
        );
      }
    }

    const resourceMetrics: JSONArray = [];
    const baseHostAttrs: Array<JSONObject> =
      buildHostResourceAttributes(snapshot);

    if (hostMetrics.length > 0) {
      resourceMetrics.push({
        resource: {
          attributes: baseHostAttrs,
        },
        scopeMetrics: [
          {
            scope: {
              name: HOST_PROBE_SCOPE_NAME,
              version: HOST_PROBE_SCOPE_VERSION,
            },
            metrics: hostMetrics,
          },
        ],
      });
    }

    // 13. Per-process OTLP resources (matching OTel hostmetrics process scraper)
    if (snapshot.processes && snapshot.processes.length > 0) {
      for (const proc of snapshot.processes) {
        const procMetrics: Array<JSONObject> = [];

        if (
          typeof proc.cpuUtilization === "number" &&
          Number.isFinite(proc.cpuUtilization) &&
          proc.cpuUtilization >= 0
        ) {
          const cpuDp: JSONObject | null = makeGaugeDatapoint({
            timeUnixNano,
            value: clampRatio(proc.cpuUtilization),
            attributes: { state: "user" },
          });

          if (cpuDp) {
            const m: JSONObject | null = makeGaugeMetric({
              name: "process.cpu.utilization",
              unit: "1",
              dataPoints: [cpuDp],
            });

            if (m) {
              procMetrics.push(m);
              datapointCount += 1;
            }
          }
        }

        if (
          typeof proc.memoryRssBytes === "number" &&
          Number.isFinite(proc.memoryRssBytes) &&
          proc.memoryRssBytes >= 0
        ) {
          const memDp: JSONObject | null = makeGaugeDatapoint({
            timeUnixNano,
            value: Math.round(proc.memoryRssBytes),
          });

          if (memDp) {
            const m: JSONObject | null = makeGaugeMetric({
              name: "process.memory.usage",
              unit: "By",
              dataPoints: [memDp],
            });

            if (m) {
              procMetrics.push(m);
              datapointCount += 1;
            }
          }
        }

        if (procMetrics.length === 0) {
          continue;
        }

        const procResourceAttrs: Array<JSONObject> = [
          stringAttr("host.name", snapshot.hostIdentifier),
          stringAttr("process.pid", proc.pid),
          stringAttr("process.executable.name", proc.executableName),
        ];

        if (snapshot.osType) {
          procResourceAttrs.push(
            stringAttr("os.type", snapshot.osType.toLowerCase()),
          );
        }

        if (proc.command) {
          procResourceAttrs.push(stringAttr("process.command", proc.command));
        }

        if (proc.owner) {
          procResourceAttrs.push(stringAttr("process.owner", proc.owner));
        }

        resourceMetrics.push({
          resource: {
            attributes: procResourceAttrs,
          },
          scopeMetrics: [
            {
              scope: {
                name: HOST_PROBE_SCOPE_NAME,
                version: HOST_PROBE_SCOPE_VERSION,
              },
              metrics: procMetrics,
            },
          ],
        });
      }
    }

    // 14. Per-systemd-unit OTLP resources (matching OTel systemd receiver)
    if (snapshot.systemdUnits && snapshot.systemdUnits.length > 0) {
      for (const unit of snapshot.systemdUnits) {
        const activeState: string = unit.activeState.trim().toLowerCase();

        if (!unit.name || !activeState) {
          continue;
        }

        const unitPoints: Array<JSONObject> = [];
        const currentDp: JSONObject | null = makeGaugeDatapoint({
          timeUnixNano,
          value: 1,
          attributes: { "systemd.unit.active_state": activeState },
        });

        if (currentDp) {
          unitPoints.push(currentDp);
        }

        /*
         * Emit 0 for "failed" whenever the unit is NOT failed so the
         * "Systemd Unit Failed" alert template resolves promptly after a
         * crashed unit is restarted or cleared with `systemctl reset-failed`.
         */
        if (activeState !== "failed") {
          const notFailedDp: JSONObject | null = makeGaugeDatapoint({
            timeUnixNano,
            value: 0,
            attributes: { "systemd.unit.active_state": "failed" },
          });

          if (notFailedDp) {
            unitPoints.push(notFailedDp);
          }
        }

        const unitMetric: JSONObject | null = makeGaugeMetric({
          name: "systemd.unit.state",
          unit: "1",
          dataPoints: unitPoints,
        });

        if (!unitMetric) {
          continue;
        }

        datapointCount += unitPoints.length;

        const unitResourceAttrs: Array<JSONObject> = [
          stringAttr("host.name", snapshot.hostIdentifier),
          stringAttr("os.type", (snapshot.osType || "linux").toLowerCase()),
          stringAttr("systemd.unit.name", unit.name),
        ];

        resourceMetrics.push({
          resource: {
            attributes: unitResourceAttrs,
          },
          scopeMetrics: [
            {
              scope: {
                name: HOST_PROBE_SCOPE_NAME,
                version: HOST_PROBE_SCOPE_VERSION,
              },
              metrics: [unitMetric],
            },
          ],
        });
      }
    }

    return {
      resourceMetrics,
      resourceCount: resourceMetrics.length,
      datapointCount,
    };
  }
}
