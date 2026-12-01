import { isJsonObject, toNumber, toText } from "./HpeWsapiClient";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";

/*
 * PURE PARSERS FOR HPE 3PAR / PRIMERA / ALLETRA 9000 WSAPI JSON (#11842).
 *
 * Every function here turns raw WSAPI JSON objects into clean typed records
 * with consistent units (bytes, microseconds, bytes/s, percentages) and
 * human-readable state names, handling the subtle field differences between
 * 3PAR OS 3.x, Primera OS 4.x and Alletra 9000 OS 9.x.
 */

const MIB_TO_BYTES: number = 1024 * 1024;
const KIB_TO_BYTES: number = 1024;
const MS_TO_USEC: number = 1000;
const GBPS_TO_BYTES_PER_SEC: number = 125_000_000;
const MBPS_TO_BYTES_PER_SEC: number = 125_000;

// Maximum sensible data reduction/compaction ratio; HPE WSAPI returns FLT_MAX (~3.4e38) when no data is written.
const MAX_VALID_RATIO: number = 10_000;

const IDENTIFIER_PATTERN: RegExp = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

export interface HpeWsapiSystem {
  identifier: string;
  serialNumber: string | null;
  name: string | null;
  model: string | null;
  systemVersion: string | null;
  masterNode: number | null;
  onlineNodes: Array<number>;
  totalNodes: number | null;
  totalCapacityMiB: number | null;
  allocatedCapacityMiB: number | null;
  freeCapacityMiB: number | null;
  failedCapacityMiB: number | null;
  dataReductionRatio: number | null;
  compactionRatio: number | null;
}

export interface HpeWsapiCapacity {
  totalBytes: number | null;
  usedBytes: number | null;
  freeBytes: number | null;
  failedBytes: number | null;
  usedPercent: number | null;
  dataReductionRatio: number | null;
  compactionRatio: number | null;
}

export interface HpeWsapiCpg {
  name: string;
  domain: string | null;
  status: string;
  statusDetail: string | null;
  raidType: string | null;
  diskType: string | null;
  totalBytes: number | null;
  usedBytes: number | null;
  growthLimitBytes: number | null;
  usedPercent: number | null;
  volumeCount: number;
  isNotNormal: boolean;
}

export interface HpeWsapiVolume {
  name: string;
  wwn: string | null;
  status: string;
  provisioningType: string | null;
  cpg: string | null;
  capacityBytes: number | null;
  usedBytes: number | null;
  snapshotUsedBytes: number | null;
  dataReductionRatio: number | null;
  readLatencyUsec: number | null;
  writeLatencyUsec: number | null;
  readIops: number | null;
  writeIops: number | null;
  readBytesPerSec: number | null;
  writeBytesPerSec: number | null;
}

export interface HpeWsapiHost {
  name: string;
  domain: string | null;
  persona: string | null;
  os: string | null;
  activePaths: number;
  vlunCount: number;
  status: string;
}

export interface HpeWsapiNode {
  name: string;
  nodeId: number;
  status: string;
  isMaster: boolean;
  model: string | null;
  systemVersion: string | null;
  cpuBusyPercent: number | null;
  isOffline: boolean;
}

export interface HpeWsapiDisk {
  name: string;
  status: string;
  diskType: string | null;
  capacityBytes: number | null;
  manufacturer: string | null;
  model: string | null;
  firmware: string | null;
  position: string | null;
  temperatureCelsius: number | null;
  isUnhealthy: boolean;
}

export interface HpeWsapiPort {
  portId: string;
  linkState: string;
  failoverState: string | null;
  mode: string | null;
  portType: string | null;
  protocol: string | null;
  speedBytesPerSec: number | null;
  inUse: boolean;
  isOffline: boolean;
  readBytesPerSec: number | null;
  writeBytesPerSec: number | null;
  iops: number | null;
  busyPercent: number | null;
}

export interface HpeWsapiRemoteCopyGroup {
  name: string;
  target: string | null;
  role: string | null;
  mode: string | null;
  status: string;
  syncStatus: string | null;
  volumeCount: number;
  isNotHealthy: boolean;
}

export interface HpeWsapiAlert {
  id: string;
  severity: "critical" | "warning";
  component: string | null;
  messageCode: string | null;
  description: string;
}

export interface HpeWsapiVolumePerf {
  readIops: number | null;
  writeIops: number | null;
  readBytesPerSec: number | null;
  writeBytesPerSec: number | null;
  readLatencyUsec: number | null;
  writeLatencyUsec: number | null;
}

export interface HpeWsapiArrayPerf {
  readIops: number;
  writeIops: number;
  readBytesPerSec: number;
  writeBytesPerSec: number;
  readLatencyUsec: number | null;
  writeLatencyUsec: number | null;
}

export interface HpeWsapiPortPerf {
  readBytesPerSec: number | null;
  writeBytesPerSec: number | null;
  iops: number | null;
  busyPercent: number | null;
}

export interface HpeWsapiArrayReading {
  wsapiVersion: string | null;
  system: HpeWsapiSystem;
  capacity: HpeWsapiCapacity;
  cpgs: Array<HpeWsapiCpg>;
  volumes: Array<HpeWsapiVolume>;
  hosts: Array<HpeWsapiHost>;
  nodes: Array<HpeWsapiNode>;
  disks: Array<HpeWsapiDisk>;
  ports: Array<HpeWsapiPort>;
  remoteCopyGroups: Array<HpeWsapiRemoteCopyGroup>;
  alerts: Array<HpeWsapiAlert>;
  arrayPerf: HpeWsapiArrayPerf | null;
  peakCpuPercent: number | null;
  isPerformanceCollected: boolean;
  listedEndpoints: Array<string>;
}

const RESOURCE_STATES: Record<number, string> = {
  1: "normal",
  2: "degraded",
  3: "failed",
  4: "new",
};

const PROVISIONING_TYPES: Record<number, string> = {
  1: "Full (FPVV)",
  2: "Thin (TPVV)",
  3: "Snapshot",
  4: "Peer",
  5: "Unknown",
  6: "Dedup (TDVV)",
  7: "Dedup Store (DDS)",
};

const RAID_TYPES: Record<number, string> = {
  1: "RAID0",
  2: "RAID1",
  3: "RAID5",
  4: "RAID6",
};

const DISK_TYPES: Record<number, string> = {
  1: "FC",
  2: "NL",
  3: "SSD",
};

const PORT_LINK_STATES: Record<number, string> = {
  1: "config_wait",
  2: "alpa_wait",
  3: "login_wait",
  4: "ready",
  5: "loss_sync",
  6: "error_state",
  7: "unknown",
  8: "nonparticipate",
  9: "coredump",
  10: "offline",
  11: "fwdead",
  12: "idle_for_reset",
  13: "dhcp_in_progress",
  14: "pending_reset",
};

const PORT_FAILOVER_STATES: Record<number, string> = {
  1: "none",
  2: "failover_pending",
  3: "failed_over",
  4: "active",
  5: "active_down",
  6: "active_failed",
  7: "failback_pending",
};

const PORT_MODES: Record<number, string> = {
  1: "Suspended",
  2: "Target",
  3: "Initiator",
  4: "Peer",
};

const PORT_TYPES: Record<number, string> = {
  1: "Host",
  2: "Disk",
  3: "Free",
  4: "iPort",
  5: "RCFC",
  6: "Peer",
  7: "RCIP",
  8: "iSCSI",
  9: "CNA",
  10: "FS",
  11: "NVMe",
};

const PORT_PROTOCOLS: Record<number, string> = {
  1: "FC",
  2: "iSCSI",
  3: "FCoE",
  4: "IP",
  5: "SAS",
  6: "NVMe",
};

const RCG_ROLES: Record<number, string> = {
  1: "Primary",
  2: "Secondary",
  3: "Primary-Rev",
  4: "Secondary-Rev",
};

const RCG_MODES: Record<number, string> = {
  1: "Sync",
  2: "Periodic",
  3: "Async",
  4: "SyncLongDistance",
};

const RCG_STATES: Record<number, string> = {
  1: "new",
  2: "starting",
  3: "started",
  4: "restart",
  5: "stopped",
  6: "failsafe",
  7: "logging",
};

const RCG_SYNC_STATUSES: Record<number, string> = {
  1: "new",
  2: "syncing",
  3: "synced",
  4: "not_synced",
  5: "stale",
  6: "new_pre_synced",
  7: "new_synced_from_snap",
  8: "stopped",
  9: "failsafe",
  10: "logging",
};

const HOST_PERSONAS: Record<number, string> = {
  1: "Generic",
  2: "Generic-ALUA",
  6: "Generic-legacy",
  7: "HPUX-legacy",
  8: "AIX-legacy",
  9: "EGENERA",
  10: "ONTAP-legacy",
  11: "VMware",
  12: "OpenVMS",
  13: "HPUX",
  15: "WindowsServer",
};

function mapEnum(
  value: unknown,
  table: Record<number, string>,
  fallback: string,
): string {
  const num: number | null = toNumber(value);
  if (num !== null && table[num]) {
    return table[num]!;
  }
  const text: string | null = toText(value);
  return text ? text.toLowerCase() : fallback;
}

function mapEnumOrNull(
  value: unknown,
  table: Record<number, string>,
): string | null {
  const num: number | null = toNumber(value);
  if (num !== null && table[num]) {
    return table[num]!;
  }
  return toText(value);
}

function mibToBytes(value: unknown): number | null {
  const num: number | null = toNumber(value);
  return num !== null && num >= 0 ? Math.round(num * MIB_TO_BYTES) : null;
}

function validRatio(value: unknown): number | null {
  const num: number | null = toNumber(value);
  if (num === null || num <= 0 || num >= MAX_VALID_RATIO) {
    return null;
  }
  return num;
}

export function sanitizeArrayIdentifier(
  serialNumber: string | null,
  id: string | null,
  name: string | null,
): string | null {
  for (const candidate of [serialNumber, name, id]) {
    if (!candidate) {
      continue;
    }
    const cleaned: string = candidate
      .trim()
      .replace(/[^A-Za-z0-9._-]+/g, "-")
      .replace(/^[^A-Za-z0-9]+/, "")
      .slice(0, 64);
    if (cleaned && IDENTIFIER_PATTERN.test(cleaned)) {
      return cleaned;
    }
  }
  return null;
}

export function readSystem(raw: JSONObject): HpeWsapiSystem | null {
  const serialNumber: string | null = toText(raw["serialNumber"]);
  const name: string | null = toText(raw["name"]);
  const id: string | null = toText(raw["id"]);
  const identifier: string | null = sanitizeArrayIdentifier(
    serialNumber,
    id,
    name,
  );
  if (!identifier) {
    return null;
  }

  const onlineNodes: Array<number> = Array.isArray(raw["onlineNodes"])
    ? (raw["onlineNodes"] as JSONArray)
        .map((entry: JSONValue): number | null => {
          return toNumber(entry);
        })
        .filter((entry: number | null): entry is number => {
          return entry !== null;
        })
    : [];

  const efficiency: JSONObject | null = isJsonObject(raw["capacityEfficiency"])
    ? (raw["capacityEfficiency"] as JSONObject)
    : null;

  return {
    identifier: identifier,
    serialNumber: serialNumber,
    name: name,
    model: toText(raw["model"]),
    systemVersion: toText(raw["systemVersion"]),
    masterNode: toNumber(raw["masterNode"]),
    onlineNodes: onlineNodes,
    totalNodes: toNumber(raw["totalNodes"]),
    totalCapacityMiB: toNumber(raw["totalCapacityMiB"]),
    allocatedCapacityMiB: toNumber(raw["allocatedCapacityMiB"]),
    freeCapacityMiB: toNumber(raw["freeCapacityMiB"]),
    failedCapacityMiB: toNumber(raw["failedCapacityMiB"]),
    dataReductionRatio: efficiency
      ? validRatio(efficiency["dataReduction"]) ??
        validRatio(efficiency["deduplication"])
      : null,
    compactionRatio: efficiency ? validRatio(efficiency["compaction"]) : null,
  };
}

export function readCapacity(
  raw: JSONObject | null,
  system: HpeWsapiSystem,
): HpeWsapiCapacity {
  const allCap: JSONObject | null =
    raw && isJsonObject(raw["allCapacity"])
      ? (raw["allCapacity"] as JSONObject)
      : null;
  const allocated: JSONObject | null =
    allCap && isJsonObject(allCap["allocated"])
      ? (allCap["allocated"] as JSONObject)
      : null;
  const efficiency: JSONObject | null =
    allCap && isJsonObject(allCap["capacityEfficiency"])
      ? (allCap["capacityEfficiency"] as JSONObject)
      : raw && isJsonObject(raw["capacityEfficiency"])
        ? (raw["capacityEfficiency"] as JSONObject)
        : null;

  const totalMiB: number | null =
    toNumber(allCap?.["totalMiB"]) ?? system.totalCapacityMiB;
  const allocatedMiB: number | null =
    toNumber(allocated?.["totalAllocatedMiB"]) ?? system.allocatedCapacityMiB;
  const freeMiB: number | null =
    toNumber(allCap?.["freeMiB"]) ??
    toNumber(allocated?.["freeMiB"]) ??
    system.freeCapacityMiB;
  const failedMiB: number | null =
    toNumber(allCap?.["failedCapacityMiB"]) ??
    toNumber(allocated?.["failedCapacityMiB"]) ??
    system.failedCapacityMiB;

  const totalBytes: number | null = mibToBytes(totalMiB);
  let usedBytes: number | null = mibToBytes(allocatedMiB);
  let freeBytes: number | null = mibToBytes(freeMiB);
  const failedBytes: number | null = mibToBytes(failedMiB);

  if (totalBytes !== null && usedBytes === null && freeBytes !== null) {
    usedBytes = Math.max(0, totalBytes - freeBytes);
  } else if (totalBytes !== null && freeBytes === null && usedBytes !== null) {
    freeBytes = Math.max(0, totalBytes - usedBytes);
  }

  const usedPercent: number | null =
    totalBytes !== null && totalBytes > 0 && usedBytes !== null
      ? Math.min(100, Math.max(0, (usedBytes / totalBytes) * 100))
      : null;

  const dataReductionRatio: number | null =
    (efficiency
      ? validRatio(efficiency["dataReduction"]) ??
        validRatio(efficiency["deduplication"])
      : null) ?? system.dataReductionRatio;
  const compactionRatio: number | null =
    (efficiency ? validRatio(efficiency["compaction"]) : null) ??
    system.compactionRatio;

  return {
    totalBytes,
    usedBytes,
    freeBytes,
    failedBytes,
    usedPercent,
    dataReductionRatio,
    compactionRatio,
  };
}

export function readCpg(raw: JSONObject): HpeWsapiCpg | null {
  const name: string | null = toText(raw["name"]);
  if (!name) {
    return null;
  }

  const status: string = mapEnum(raw["state"], RESOURCE_STATES, "normal");
  const isNotNormal: boolean = status === "degraded" || status === "failed";

  const usr: JSONObject | null = isJsonObject(raw["UsrUsage"])
    ? (raw["UsrUsage"] as JSONObject)
    : null;
  const sa: JSONObject | null = isJsonObject(raw["SAUsage"])
    ? (raw["SAUsage"] as JSONObject)
    : null;
  const sd: JSONObject | null = isJsonObject(raw["SDUsage"])
    ? (raw["SDUsage"] as JSONObject)
    : null;

  const totalMiB: number =
    (toNumber(usr?.["totalMiB"]) || 0) +
    (toNumber(sa?.["totalMiB"]) || 0) +
    (toNumber(sd?.["totalMiB"]) || 0);
  const usedMiB: number =
    (toNumber(usr?.["usedMiB"]) || 0) +
    (toNumber(sa?.["usedMiB"]) || 0) +
    (toNumber(sd?.["usedMiB"]) || 0);

  const sdGrowth: JSONObject | null = isJsonObject(raw["SDGrowth"])
    ? (raw["SDGrowth"] as JSONObject)
    : null;
  const growthLimitMiB: number | null = toNumber(sdGrowth?.["limitMiB"]);
  const growthLimitBytes: number | null =
    growthLimitMiB !== null && growthLimitMiB > 0
      ? Math.round(growthLimitMiB * MIB_TO_BYTES)
      : null;

  const totalBytes: number | null =
    usr || sa || sd ? Math.round(totalMiB * MIB_TO_BYTES) : null;
  const usedBytes: number | null =
    usr || sa || sd ? Math.round(usedMiB * MIB_TO_BYTES) : null;

  const denominatorBytes: number | null =
    growthLimitBytes !== null && growthLimitBytes > 0
      ? growthLimitBytes
      : totalBytes;
  const usedPercent: number | null =
    denominatorBytes !== null && denominatorBytes > 0 && usedBytes !== null
      ? Math.min(100, Math.max(0, (usedBytes / denominatorBytes) * 100))
      : null;

  const layout: JSONObject | null = isJsonObject(raw["LDLayout"])
    ? (raw["LDLayout"] as JSONObject)
    : sdGrowth && isJsonObject(sdGrowth["LDLayout"])
      ? (sdGrowth["LDLayout"] as JSONObject)
      : null;
  const raidType: string | null = layout
    ? mapEnumOrNull(layout["RAIDType"], RAID_TYPES)
    : null;
  let diskType: string | null = null;
  if (layout && Array.isArray(layout["diskPatterns"])) {
    const firstPattern: JSONValue | undefined = (
      layout["diskPatterns"] as JSONArray
    )[0];
    if (isJsonObject(firstPattern)) {
      diskType = mapEnumOrNull(firstPattern["diskType"], DISK_TYPES);
    }
  }

  const volumeCount: number =
    (toNumber(raw["numTPVVs"]) || 0) +
    (toNumber(raw["numFPVVs"]) || 0) +
    (toNumber(raw["numTDVVs"]) || 0);

  const detailStates: Array<string> = [];
  for (const key of ["failedStates", "degradedStates"]) {
    if (Array.isArray(raw[key]) && (raw[key] as JSONArray).length > 0) {
      detailStates.push(
        `${key === "failedStates" ? "failed" : "degraded"}: ${(
          raw[key] as JSONArray
        )
          .map(String)
          .join(", ")}`,
      );
    }
  }

  return {
    name,
    domain: toText(raw["domain"]),
    status,
    statusDetail: detailStates.length > 0 ? detailStates.join("; ") : null,
    raidType,
    diskType,
    totalBytes,
    usedBytes,
    growthLimitBytes,
    usedPercent,
    volumeCount,
    isNotNormal,
  };
}

export function readVolume(
  raw: JSONObject,
  perfByVolume: Map<string, HpeWsapiVolumePerf>,
): HpeWsapiVolume | null {
  const name: string | null = toText(raw["name"]);
  if (!name || name.startsWith(".")) {
    // Skip internal hidden system volumes such as .srdata.
    return null;
  }

  const status: string = mapEnum(raw["state"], RESOURCE_STATES, "normal");
  const provisioningType: string | null = mapEnumOrNull(
    raw["provisioningType"],
    PROVISIONING_TYPES,
  );
  const capacityBytes: number | null = mibToBytes(raw["sizeMiB"]);

  const userSpace: JSONObject | null = isJsonObject(raw["userSpace"])
    ? (raw["userSpace"] as JSONObject)
    : null;
  const snapshotSpace: JSONObject | null = isJsonObject(raw["snapshotSpace"])
    ? (raw["snapshotSpace"] as JSONObject)
    : null;
  const adminSpace: JSONObject | null = isJsonObject(raw["adminSpace"])
    ? (raw["adminSpace"] as JSONObject)
    : null;

  const userUsedMiB: number | null = toNumber(userSpace?.["usedMiB"]);
  const snapUsedMiB: number | null = toNumber(snapshotSpace?.["usedMiB"]);
  const adminUsedMiB: number | null = toNumber(adminSpace?.["usedMiB"]);

  const usedBytes: number | null =
    userUsedMiB !== null || snapUsedMiB !== null || adminUsedMiB !== null
      ? Math.round(
          ((userUsedMiB || 0) + (snapUsedMiB || 0) + (adminUsedMiB || 0)) *
            MIB_TO_BYTES,
        )
      : null;
  const snapshotUsedBytes: number | null = mibToBytes(snapUsedMiB);

  const efficiency: JSONObject | null = isJsonObject(raw["capacityEfficiency"])
    ? (raw["capacityEfficiency"] as JSONObject)
    : null;
  const dataReductionRatio: number | null = efficiency
    ? validRatio(efficiency["dataReduction"]) ??
      validRatio(efficiency["compaction"])
    : null;

  const perf: HpeWsapiVolumePerf | undefined = perfByVolume.get(name);

  return {
    name,
    wwn: toText(raw["wwn"]),
    status,
    provisioningType,
    cpg: toText(raw["userCPG"]) || toText(raw["cpgName"]),
    capacityBytes,
    usedBytes,
    snapshotUsedBytes,
    dataReductionRatio,
    readLatencyUsec: perf?.readLatencyUsec ?? null,
    writeLatencyUsec: perf?.writeLatencyUsec ?? null,
    readIops: perf?.readIops ?? null,
    writeIops: perf?.writeIops ?? null,
    readBytesPerSec: perf?.readBytesPerSec ?? null,
    writeBytesPerSec: perf?.writeBytesPerSec ?? null,
  };
}

export function countVlunsByHost(
  vluns: Array<JSONObject>,
): Map<string, number> {
  const counts: Map<string, number> = new Map();
  for (const vlun of vluns) {
    const hostname: string | null = toText(vlun["hostname"]);
    if (!hostname) {
      continue;
    }
    counts.set(hostname, (counts.get(hostname) || 0) + 1);
  }
  return counts;
}

export function readHost(
  raw: JSONObject,
  vlunCounts: Map<string, number>,
): HpeWsapiHost | null {
  const name: string | null = toText(raw["name"]);
  if (!name) {
    return null;
  }

  const fcPaths: JSONArray = Array.isArray(raw["FCPaths"])
    ? (raw["FCPaths"] as JSONArray)
    : [];
  const iscsiPaths: JSONArray = Array.isArray(raw["iSCSIPaths"])
    ? (raw["iSCSIPaths"] as JSONArray)
    : [];
  const allPaths: JSONArray = [...fcPaths, ...iscsiPaths];

  let activePaths: number = 0;
  for (const pathEntry of allPaths) {
    if (!isJsonObject(pathEntry)) {
      continue;
    }
    // A path with a portPos is logged in to a controller port.
    if (pathEntry["portPos"] !== undefined && pathEntry["portPos"] !== null) {
      activePaths++;
    }
  }

  const descriptors: JSONObject | null = isJsonObject(raw["descriptors"])
    ? (raw["descriptors"] as JSONObject)
    : null;
  const vlunCount: number = vlunCounts.get(name) || 0;

  const status: string =
    allPaths.length > 0 && activePaths === 0 ? "no paths" : "online";

  return {
    name,
    domain: toText(raw["domain"]),
    persona: mapEnumOrNull(raw["persona"], HOST_PERSONAS),
    os: toText(descriptors?.["os"]),
    activePaths,
    vlunCount,
    status,
  };
}

export function readNodes(
  rawNodes: Array<JSONObject> | null,
  system: HpeWsapiSystem,
  cpuByNode: Map<string, number>,
): Array<HpeWsapiNode> {
  const nodes: Array<HpeWsapiNode> = [];

  if (rawNodes && rawNodes.length > 0) {
    for (const raw of rawNodes) {
      const nodeId: number | null =
        toNumber(raw["id"]) ?? toNumber(raw["node"]);
      if (nodeId === null) {
        continue;
      }
      const name: string = toText(raw["name"]) || `Node ${nodeId}`;
      const rawState: unknown = raw["state"];
      let status: string;
      if (typeof rawState === "string") {
        status = rawState.trim().toLowerCase();
      } else {
        const stateNum: number | null = toNumber(rawState);
        if (stateNum === 1) {
          status = "online";
        } else if (stateNum === 2) {
          status = "degraded";
        } else if (stateNum === 3) {
          status = "offline";
        } else {
          status = system.onlineNodes.includes(nodeId) ? "online" : "offline";
        }
      }
      const isOffline: boolean =
        status !== "online" && status !== "ok" && status !== "normal";
      const cpu: number | null =
        cpuByNode.get(String(nodeId)) ?? cpuByNode.get(name) ?? null;

      nodes.push({
        name,
        nodeId,
        status,
        isMaster:
          raw["master"] === true ||
          raw["isMaster"] === true ||
          system.masterNode === nodeId,
        model: toText(raw["model"]) || system.model,
        systemVersion: toText(raw["version"]) || system.systemVersion,
        cpuBusyPercent: cpu,
        isOffline,
      });
    }
    return nodes;
  }

  // Synthesize nodes from /api/v1/system when /api/v1/nodes is absent (older 3PAR OS).
  const count: number =
    system.totalNodes ??
    (system.onlineNodes.length > 0 ? Math.max(...system.onlineNodes) + 1 : 0);
  for (let nodeId: number = 0; nodeId < count; nodeId++) {
    const isOnline: boolean = system.onlineNodes.includes(nodeId);
    const name: string = `Node ${nodeId}`;
    nodes.push({
      name,
      nodeId,
      status: isOnline ? "online" : "offline",
      isMaster: system.masterNode === nodeId,
      model: system.model,
      systemVersion: system.systemVersion,
      cpuBusyPercent:
        cpuByNode.get(String(nodeId)) ?? cpuByNode.get(name) ?? null,
      isOffline: !isOnline,
    });
  }

  return nodes;
}

export function readDisk(raw: JSONObject): HpeWsapiDisk | null {
  const idText: string | null = toText(raw["id"]);
  const name: string | null =
    toText(raw["name"]) || (idText ? `PD ${idText}` : null);
  if (!name) {
    return null;
  }

  const status: string = mapEnum(raw["state"], RESOURCE_STATES, "normal");
  const isUnhealthy: boolean = status === "degraded" || status === "failed";

  let position: string | null = toText(raw["position"]);
  if (!position && isJsonObject(raw["position"])) {
    const pos: JSONObject = raw["position"] as JSONObject;
    const cage: string | null = toText(pos["cage"]);
    const mag: string | null = toText(pos["sled"]) ?? toText(pos["magazine"]);
    const diskPos: string | null =
      toText(pos["diskPos"]) ?? toText(pos["disk"]);
    if (cage !== null) {
      position = [cage, mag, diskPos].filter(Boolean).join(":");
    }
  } else if (!position && raw["cage"] !== undefined) {
    position = `Cage ${raw["cage"]}`;
  }

  const capacityBytes: number | null =
    mibToBytes(raw["totalSizeMiB"]) ?? mibToBytes(raw["sizeMiB"]);

  return {
    name,
    status,
    diskType: mapEnumOrNull(raw["type"], DISK_TYPES),
    capacityBytes,
    manufacturer: toText(raw["manufacturer"]) || toText(raw["vendor"]),
    model: toText(raw["model"]),
    firmware: toText(raw["fwVersion"]) || toText(raw["firmwareVersion"]),
    position,
    temperatureCelsius: toNumber(raw["temperature"]),
    isUnhealthy,
  };
}

export function formatPortPos(rawPos: unknown): string | null {
  if (typeof rawPos === "string" && rawPos.trim()) {
    return rawPos.trim();
  }
  if (!isJsonObject(rawPos)) {
    return null;
  }
  const node: number | null = toNumber(rawPos["node"]);
  const slot: number | null = toNumber(rawPos["slot"]);
  const cardPort: number | null =
    toNumber(rawPos["cardPort"]) ?? toNumber(rawPos["port"]);
  if (node === null || slot === null || cardPort === null) {
    return null;
  }
  return `${node}:${slot}:${cardPort}`;
}

function parsePortSpeedBytesPerSec(raw: JSONObject): number | null {
  const speedVal: unknown = raw["speed"] ?? raw["linkSpeed"];
  const num: number | null = toNumber(speedVal);
  if (num !== null && num > 0) {
    // WSAPI reports numeric speed in Gbps on FC/iSCSI ports (e.g., 16, 32) or Mbps (e.g., 10000).
    return num >= 1000
      ? Math.round(num * MBPS_TO_BYTES_PER_SEC)
      : Math.round(num * GBPS_TO_BYTES_PER_SEC);
  }
  const text: string | null = toText(speedVal);
  if (!text) {
    return null;
  }
  const gbps: RegExpMatchArray | null = text.match(/(\d+(?:\.\d+)?)\s*gb/i);
  if (gbps) {
    return Math.round(Number(gbps[1]) * GBPS_TO_BYTES_PER_SEC);
  }
  const mbps: RegExpMatchArray | null = text.match(/(\d+(?:\.\d+)?)\s*mb/i);
  if (mbps) {
    return Math.round(Number(mbps[1]) * MBPS_TO_BYTES_PER_SEC);
  }
  return null;
}

export function readPort(
  raw: JSONObject,
  perfByPort: Map<string, HpeWsapiPortPerf>,
): HpeWsapiPort | null {
  const portId: string | null =
    formatPortPos(raw["portPos"]) ||
    (raw["node"] !== undefined &&
    raw["slot"] !== undefined &&
    raw["port"] !== undefined
      ? `${raw["node"]}:${raw["slot"]}:${raw["port"]}`
      : null);
  if (!portId) {
    return null;
  }

  const linkState: string = mapEnum(
    raw["linkState"] ?? raw["state"],
    PORT_LINK_STATES,
    "unknown",
  );
  const failoverState: string | null = mapEnumOrNull(
    raw["failoverState"],
    PORT_FAILOVER_STATES,
  );
  const mode: string | null = mapEnumOrNull(raw["mode"], PORT_MODES);
  const portType: string | null = mapEnumOrNull(raw["type"], PORT_TYPES);
  const protocol: string | null = mapEnumOrNull(
    raw["protocol"],
    PORT_PROTOCOLS,
  );

  // Free ports (type 3 / "Free") are unconfigured and expected to be offline.
  const isFree: boolean = (portType || "").toLowerCase() === "free";
  const inUse: boolean = !isFree;
  const isOffline: boolean = inUse && linkState !== "ready";

  const perf: HpeWsapiPortPerf | undefined = perfByPort.get(portId);

  return {
    portId,
    linkState,
    failoverState:
      failoverState && failoverState !== "none" ? failoverState : null,
    mode,
    portType,
    protocol,
    speedBytesPerSec: parsePortSpeedBytesPerSec(raw),
    inUse,
    isOffline,
    readBytesPerSec: perf?.readBytesPerSec ?? null,
    writeBytesPerSec: perf?.writeBytesPerSec ?? null,
    iops: perf?.iops ?? null,
    busyPercent: perf?.busyPercent ?? null,
  };
}

export function readRemoteCopyGroup(
  raw: JSONObject,
): HpeWsapiRemoteCopyGroup | null {
  const name: string | null = toText(raw["name"]);
  if (!name) {
    return null;
  }

  const targets: Array<JSONObject> = Array.isArray(raw["targets"])
    ? (raw["targets"] as JSONArray).filter(isJsonObject)
    : [];
  const primaryTarget: JSONObject | undefined = targets[0];

  const targetName: string | null = toText(primaryTarget?.["targetName"]);
  const role: string | null = mapEnumOrNull(
    primaryTarget?.["role"] ?? raw["role"],
    RCG_ROLES,
  );
  const mode: string | null = mapEnumOrNull(
    primaryTarget?.["mode"] ?? raw["mode"],
    RCG_MODES,
  );
  const groupState: string = mapEnum(
    primaryTarget?.["state"] ?? raw["state"],
    RCG_STATES,
    "started",
  );
  const syncStatus: string | null =
    primaryTarget?.["syncStatus"] !== undefined
      ? mapEnum(primaryTarget["syncStatus"], RCG_SYNC_STATUSES, "synced")
      : null;

  const volumes: number = Array.isArray(raw["volumes"])
    ? (raw["volumes"] as JSONArray).length
    : 0;

  const badGroupStates: ReadonlyArray<string> = [
    "stopped",
    "failsafe",
    "logging",
  ];
  const badSyncStatuses: ReadonlyArray<string> = [
    "not_synced",
    "stale",
    "stopped",
    "failsafe",
    "logging",
  ];
  const isNotHealthy: boolean =
    badGroupStates.includes(groupState) ||
    (syncStatus !== null && badSyncStatuses.includes(syncStatus));

  const status: string =
    isNotHealthy && syncStatus && badSyncStatuses.includes(syncStatus)
      ? syncStatus
      : groupState;

  return {
    name,
    target: targetName,
    role,
    mode,
    status,
    syncStatus,
    volumeCount: volumes,
    isNotHealthy,
  };
}

/*
 * WSAPI alert states: 1 = NEW (open/unacknowledged), 2 = ACKED, 3 = FIXED,
 * 4 = REMOVED, 5 = AUTOFIXED. Only open unacknowledged alerts count.
 * Severities: 0 = Fatal, 1 = Critical, 2 = Major -> critical;
 * 3 = Minor, 4 = Degraded -> warning; 5 = Informational (ignored).
 */
export function readAlert(raw: JSONObject): HpeWsapiAlert | null {
  const rawState: unknown = raw["state"];
  const stateNum: number | null = toNumber(rawState);
  const stateText: string = (toText(rawState) || "").toLowerCase();

  if (stateNum !== null) {
    if (stateNum !== 1) {
      return null;
    }
  } else if (
    stateText &&
    !["new", "unacknowledged", "open", "active"].includes(stateText)
  ) {
    return null;
  }

  const rawSeverity: unknown = raw["severity"];
  const sevNum: number | null = toNumber(rawSeverity);
  const sevText: string = (toText(rawSeverity) || "").toLowerCase();

  let severity: "critical" | "warning" | null = null;
  if (sevNum !== null) {
    if (sevNum <= 2) {
      severity = "critical";
    } else if (sevNum <= 4) {
      severity = "warning";
    }
  } else if (["fatal", "critical", "major"].includes(sevText)) {
    severity = "critical";
  } else if (["minor", "degraded", "warning"].includes(sevText)) {
    severity = "warning";
  }

  if (!severity) {
    return null;
  }

  const id: string =
    toText(raw["id"]) || toText(raw["serialNumber"]) || "unknown";
  const component: string | null =
    toText(raw["component"]) ||
    toText(raw["resourceName"]) ||
    toText(raw["associatedResource"]);
  const messageCode: string | null =
    toText(raw["messageCode"]) || toText(raw["alertCode"]);
  const description: string =
    toText(raw["message"]) ||
    toText(raw["description"]) ||
    messageCode ||
    `HPE alert ${id}`;

  return {
    id,
    severity,
    component,
    messageCode,
    description: description.slice(0, 300),
  };
}

interface RwtTriplet {
  read: number | null;
  write: number | null;
  total: number | null;
}

function readRwt(value: unknown): RwtTriplet {
  if (!isJsonObject(value)) {
    return { read: null, write: null, total: null };
  }
  return {
    read: toNumber(value["read"]),
    write: toNumber(value["write"]),
    total: toNumber(value["total"]),
  };
}

export function readVlunStatistics(raw: JSONObject | null): {
  byVolume: Map<string, HpeWsapiVolumePerf>;
  arrayPerf: HpeWsapiArrayPerf | null;
} {
  const byVolume: Map<string, HpeWsapiVolumePerf> = new Map();
  if (!raw || !Array.isArray(raw["members"])) {
    return { byVolume, arrayPerf: null };
  }

  const members: Array<JSONObject> = (raw["members"] as JSONArray).filter(
    isJsonObject,
  );
  if (members.length === 0) {
    return { byVolume, arrayPerf: null };
  }

  // Aggregate VLUN samples per volume (handles ungrouped responses with multiple VLUN paths per volume).
  const volAccum: Map<
    string,
    {
      readIops: number;
      writeIops: number;
      readBytesPerSec: number;
      writeBytesPerSec: number;
      readLatWeighted: number;
      writeLatWeighted: number;
      readLatFallbackSum: number;
      readLatFallbackCount: number;
      writeLatFallbackSum: number;
      writeLatFallbackCount: number;
    }
  > = new Map();

  let totalReadIops: number = 0;
  let totalWriteIops: number = 0;
  let totalReadBytes: number = 0;
  let totalWriteBytes: number = 0;
  let arrayReadLatWeighted: number = 0;
  let arrayWriteLatWeighted: number = 0;
  let sawAnyData: boolean = false;

  for (const member of members) {
    const io: RwtTriplet = readRwt(member["IO"]);
    const kbytes: RwtTriplet = readRwt(member["KBytes"] ?? member["Kbytes"]);
    const svcMs: RwtTriplet = readRwt(member["serviceTimeMS"]);

    const readIops: number = Math.max(0, io.read ?? 0);
    const writeIops: number = Math.max(0, io.write ?? 0);
    const readBytes: number = Math.max(0, (kbytes.read ?? 0) * KIB_TO_BYTES);
    const writeBytes: number = Math.max(0, (kbytes.write ?? 0) * KIB_TO_BYTES);
    const readLatUsec: number | null =
      svcMs.read !== null && svcMs.read >= 0 ? svcMs.read * MS_TO_USEC : null;
    const writeLatUsec: number | null =
      svcMs.write !== null && svcMs.write >= 0
        ? svcMs.write * MS_TO_USEC
        : null;

    if (
      io.read !== null ||
      io.write !== null ||
      kbytes.read !== null ||
      kbytes.write !== null ||
      readLatUsec !== null ||
      writeLatUsec !== null
    ) {
      sawAnyData = true;
    }

    totalReadIops += readIops;
    totalWriteIops += writeIops;
    totalReadBytes += readBytes;
    totalWriteBytes += writeBytes;
    if (readLatUsec !== null && readIops > 0) {
      arrayReadLatWeighted += readLatUsec * readIops;
    }
    if (writeLatUsec !== null && writeIops > 0) {
      arrayWriteLatWeighted += writeLatUsec * writeIops;
    }

    const volName: string | null =
      toText(member["vvName"]) ||
      toText(member["name"]) ||
      toText(member["elementName"]);
    if (!volName || volName.startsWith(".")) {
      continue;
    }

    let acc:
      | {
          readIops: number;
          writeIops: number;
          readBytesPerSec: number;
          writeBytesPerSec: number;
          readLatWeighted: number;
          writeLatWeighted: number;
          readLatFallbackSum: number;
          readLatFallbackCount: number;
          writeLatFallbackSum: number;
          writeLatFallbackCount: number;
        }
      | undefined = volAccum.get(volName);
    if (!acc) {
      acc = {
        readIops: 0,
        writeIops: 0,
        readBytesPerSec: 0,
        writeBytesPerSec: 0,
        readLatWeighted: 0,
        writeLatWeighted: 0,
        readLatFallbackSum: 0,
        readLatFallbackCount: 0,
        writeLatFallbackSum: 0,
        writeLatFallbackCount: 0,
      };
      volAccum.set(volName, acc);
    }

    acc.readIops += readIops;
    acc.writeIops += writeIops;
    acc.readBytesPerSec += readBytes;
    acc.writeBytesPerSec += writeBytes;
    if (readLatUsec !== null) {
      acc.readLatWeighted += readLatUsec * readIops;
      acc.readLatFallbackSum += readLatUsec;
      acc.readLatFallbackCount++;
    }
    if (writeLatUsec !== null) {
      acc.writeLatWeighted += writeLatUsec * writeIops;
      acc.writeLatFallbackSum += writeLatUsec;
      acc.writeLatFallbackCount++;
    }
  }

  for (const [volName, acc] of volAccum.entries()) {
    byVolume.set(volName, {
      readIops: acc.readIops,
      writeIops: acc.writeIops,
      readBytesPerSec: acc.readBytesPerSec,
      writeBytesPerSec: acc.writeBytesPerSec,
      readLatencyUsec:
        acc.readIops > 0
          ? acc.readLatWeighted / acc.readIops
          : acc.readLatFallbackCount > 0
            ? acc.readLatFallbackSum / acc.readLatFallbackCount
            : null,
      writeLatencyUsec:
        acc.writeIops > 0
          ? acc.writeLatWeighted / acc.writeIops
          : acc.writeLatFallbackCount > 0
            ? acc.writeLatFallbackSum / acc.writeLatFallbackCount
            : null,
    });
  }

  if (!sawAnyData) {
    return { byVolume, arrayPerf: null };
  }

  return {
    byVolume,
    arrayPerf: {
      readIops: totalReadIops,
      writeIops: totalWriteIops,
      readBytesPerSec: totalReadBytes,
      writeBytesPerSec: totalWriteBytes,
      readLatencyUsec:
        totalReadIops > 0 ? arrayReadLatWeighted / totalReadIops : null,
      writeLatencyUsec:
        totalWriteIops > 0 ? arrayWriteLatWeighted / totalWriteIops : null,
    },
  };
}

export function readPortStatistics(
  raw: JSONObject | null,
): Map<string, HpeWsapiPortPerf> {
  const byPort: Map<string, HpeWsapiPortPerf> = new Map();
  if (!raw || !Array.isArray(raw["members"])) {
    return byPort;
  }

  for (const member of (raw["members"] as JSONArray).filter(isJsonObject)) {
    const portId: string | null = formatPortPos(member["portPos"]);
    if (!portId) {
      continue;
    }
    const io: RwtTriplet = readRwt(member["IO"]);
    const kbytes: RwtTriplet = readRwt(member["KBytes"] ?? member["Kbytes"]);
    const busyPct: number | null = toNumber(member["busyPct"]);

    const totalIops: number | null =
      io.total ??
      (io.read !== null || io.write !== null
        ? (io.read || 0) + (io.write || 0)
        : null);

    byPort.set(portId, {
      readBytesPerSec:
        kbytes.read !== null && kbytes.read >= 0
          ? kbytes.read * KIB_TO_BYTES
          : null,
      writeBytesPerSec:
        kbytes.write !== null && kbytes.write >= 0
          ? kbytes.write * KIB_TO_BYTES
          : null,
      iops: totalIops !== null && totalIops >= 0 ? totalIops : null,
      busyPercent:
        busyPct !== null && busyPct >= 0 && busyPct <= 100 ? busyPct : null,
    });
  }

  return byPort;
}

export function readCpuStatistics(raw: JSONObject | null): {
  byNode: Map<string, number>;
  peakCpuPercent: number | null;
} {
  const byNode: Map<string, number> = new Map();
  if (!raw || !Array.isArray(raw["members"])) {
    return { byNode, peakCpuPercent: null };
  }

  const samplesByNode: Map<string, Array<number>> = new Map();

  for (const member of (raw["members"] as JSONArray).filter(isJsonObject)) {
    const nodeText: string | null = toText(member["node"]);
    if (!nodeText) {
      continue;
    }

    let pct: number | null =
      toNumber(member["totalPct"]) ?? toNumber(member["busyPct"]);
    if (pct === null) {
      const idle: number | null = toNumber(member["idlePct"]);
      if (idle !== null) {
        pct = Math.max(0, Math.min(100, 100 - idle));
      } else {
        const user: number | null = toNumber(member["userPct"]);
        const sys: number | null = toNumber(member["sysPct"]);
        if (user !== null || sys !== null) {
          pct = Math.max(0, Math.min(100, (user || 0) + (sys || 0)));
        }
      }
    }

    if (pct === null || pct < 0 || pct > 100) {
      continue;
    }

    const list: Array<number> = samplesByNode.get(nodeText) || [];
    list.push(pct);
    samplesByNode.set(nodeText, list);
  }

  let peak: number | null = null;
  for (const [nodeKey, values] of samplesByNode.entries()) {
    const avg: number =
      values.reduce((sum: number, v: number): number => {
        return sum + v;
      }, 0) / values.length;
    byNode.set(nodeKey, avg);
    if (peak === null || avg > peak) {
      peak = avg;
    }
  }

  return { byNode, peakCpuPercent: peak };
}
