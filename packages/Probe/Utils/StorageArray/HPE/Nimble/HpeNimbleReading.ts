import { isJsonObject, toBool, toNumber, toText } from "./HpeNimbleClient";
import { JSONArray, JSONObject } from "Common/Types/JSON";

/*
 * PURE PARSERS FOR HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE REST API v1
 * JSON (#11856).
 *
 * Every function turns raw Nimble OS v1 detail JSON records into typed models
 * with consistent units (bytes, microseconds, bytes/s, percentages, Celsius),
 * handling differences between Nimble OS 5.x (CS/AF/HF) and Alletra OS 6.x
 * (Alletra 6000 / 5000).
 */

const MIB_TO_BYTES: number = 1024 * 1024;
const MBPS_TO_BYTES_PER_SEC: number = 125_000;
const GBPS_TO_BYTES_PER_SEC: number = 125_000_000;
const MAX_VALID_RATIO: number = 10_000;
const IDENTIFIER_PATTERN: RegExp = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

export interface HpeNimbleGroupIdentity {
  identifier: string;
  groupId: string | null;
  serialNumber: string | null;
  name: string;
  model: string | null;
  osVersion: string | null;
  arrayCount: number;
}

export interface HpeNimbleCapacity {
  totalBytes: number | null;
  usedBytes: number | null;
  freeBytes: number | null;
  snapshotUsedBytes: number | null;
  usedPercent: number | null;
  dataReductionRatio: number | null;
  compressionRatio: number | null;
  dedupeRatio: number | null;
}

export interface HpeNimblePool {
  name: string;
  status: string;
  allFlash: boolean | null;
  dedupeEnabled: boolean | null;
  totalBytes: number | null;
  usedBytes: number | null;
  usedPercent: number | null;
  volumeCount: number;
}

export interface HpeNimbleVolume {
  name: string;
  serialNumber: string | null;
  pool: string | null;
  status: string;
  provisioningType: string;
  perfPolicy: string | null;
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
  mappedInitiatorGroups: Array<string>;
}

export interface HpeNimbleArrayPerf {
  readLatencyUsec: number | null;
  writeLatencyUsec: number | null;
  readIops: number;
  writeIops: number;
  readBytesPerSec: number;
  writeBytesPerSec: number;
}

export interface HpeNimbleHost {
  name: string;
  protocol: string | null;
  initiatorCount: number;
  volumeCount: number;
  status: string;
}

export interface HpeNimbleController {
  name: string;
  arrayName: string | null;
  status: string;
  statusDetail: string | null;
  model: string | null;
  osVersion: string | null;
  temperatureCelsius: number | null;
  isUnhealthy: boolean;
}

export interface HpeNimbleDisk {
  name: string;
  arrayName: string | null;
  status: string;
  statusDetail: string | null;
  diskType: string | null;
  capacityBytes: number | null;
  model: string | null;
  firmware: string | null;
  position: string | null;
  temperatureCelsius: number | null;
  isUnhealthy: boolean;
}

export interface HpeNimbleShelf {
  name: string;
  arrayName: string | null;
  status: string;
  statusDetail: string | null;
  model: string | null;
  position: string | null;
  temperatureCelsius: number | null;
  isUnhealthy: boolean;
}

export interface HpeNimblePort {
  name: string;
  arrayName: string | null;
  status: string;
  protocol: string;
  portType: string | null;
  inUse: boolean;
  speedBytesPerSec: number | null;
  isOffline: boolean;
}

export interface HpeNimbleReplicationPartner {
  name: string;
  target: string | null;
  partnerType: string | null;
  status: string;
  statusDetail: string | null;
  paused: boolean;
  isUnhealthy: boolean;
}

export interface HpeNimbleAlarm {
  id: string;
  severity: "critical" | "warning";
  category: string | null;
  objectName: string | null;
  description: string;
}

export interface HpeNimbleGroupReading {
  identity: HpeNimbleGroupIdentity;
  capacity: HpeNimbleCapacity;
  pools: Array<HpeNimblePool>;
  volumes: Array<HpeNimbleVolume>;
  hosts: Array<HpeNimbleHost>;
  controllers: Array<HpeNimbleController>;
  disks: Array<HpeNimbleDisk>;
  shelves: Array<HpeNimbleShelf>;
  ports: Array<HpeNimblePort>;
  replicationPartners: Array<HpeNimbleReplicationPartner>;
  alarms: Array<HpeNimbleAlarm>;
  arrayPerf: HpeNimbleArrayPerf | null;
  listedEndpoints: Array<string>;
}

function nonNegative(value: unknown): number | null {
  const num: number | null = toNumber(value);
  return num !== null && num >= 0 ? num : null;
}

function validRatio(value: unknown): number | null {
  const num: number | null = toNumber(value);
  if (num === null || num <= 0 || num > MAX_VALID_RATIO) {
    return null;
  }
  return Math.round(num * 100) / 100;
}

function validTemperature(value: unknown): number | null {
  const num: number | null = toNumber(value);
  if (num === null || num <= 0 || num > 150) {
    return null;
  }
  return num;
}

export function sanitizeGroupIdentifier(
  serialNumber: string | null,
  groupId: string | null,
  name: string | null,
): string | null {
  for (const candidate of [serialNumber, name, groupId]) {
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

export function parseNimbleOsVersion(raw: string | null): string | null {
  if (!raw) {
    return null;
  }
  // Nimble returns versions like "6.1.2.100-1048292-opt" -> keep "6.1.2.100".
  const match: RegExpMatchArray | null = raw.match(/^(\d+(?:\.\d+){1,3})/);
  return match ? match[1]! : raw;
}

export function readGroupAndCapacity(
  groups: Array<JSONObject>,
  arrays: Array<JSONObject>,
): { identity: HpeNimbleGroupIdentity; capacity: HpeNimbleCapacity } | null {
  const group: JSONObject | null = groups[0] || null;
  const leader: JSONObject | null =
    arrays.find((item: JSONObject): boolean => {
      return (toText(item["role"]) || "").toLowerCase() === "leader";
    }) ||
    arrays[0] ||
    null;

  if (!group && !leader) {
    return null;
  }

  const groupId: string | null = toText(group?.["id"]);
  const serialNumber: string | null =
    toText(leader?.["serial"]) || toText(group?.["serial"]);
  const rawName: string | null =
    toText(group?.["name"]) ||
    toText(leader?.["name"]) ||
    toText(leader?.["full_name"]);

  const identifier: string | null = sanitizeGroupIdentifier(
    serialNumber,
    groupId,
    rawName,
  );
  if (!identifier) {
    return null;
  }

  const model: string | null =
    toText(leader?.["extended_model"]) ||
    toText(leader?.["model"]) ||
    toText(group?.["model"]);
  const osVersion: string | null = parseNimbleOsVersion(
    toText(group?.["version_current"]) || toText(leader?.["version"]),
  );

  // Sum array capacities if group-level figures are absent.
  let sumTotal: number = 0;
  let sawTotal: boolean = false;
  let sumUsed: number = 0;
  let sawUsed: boolean = false;
  let sumSnap: number = 0;
  let sawSnap: boolean = false;
  let sumAvail: number = 0;
  let sawAvail: boolean = false;

  for (const arr of arrays) {
    const cap: number | null = nonNegative(arr["usable_capacity_bytes"]);
    if (cap !== null) {
      sumTotal += cap;
      sawTotal = true;
    }
    const volUsage: number | null = nonNegative(arr["vol_usage_bytes"]);
    const snapUsage: number | null = nonNegative(arr["snap_usage_bytes"]);
    const directUsage: number | null = nonNegative(arr["usage"]);
    if (directUsage !== null) {
      sumUsed += directUsage;
      sawUsed = true;
    } else if (volUsage !== null || snapUsage !== null) {
      sumUsed += (volUsage || 0) + (snapUsage || 0);
      sawUsed = true;
    }
    if (snapUsage !== null) {
      sumSnap += snapUsage;
      sawSnap = true;
    }
    const avail: number | null = nonNegative(arr["available_bytes"]);
    if (avail !== null) {
      sumAvail += avail;
      sawAvail = true;
    }
  }

  const groupTotal: number | null = nonNegative(
    group?.["usable_capacity_bytes"],
  );
  const groupVolUsed: number | null =
    nonNegative(group?.["compressed_vol_usage_bytes"]) ??
    nonNegative(group?.["vol_usage_compressed_bytes"]);
  const groupSnapUsed: number | null =
    nonNegative(group?.["compressed_snap_usage_bytes"]) ??
    nonNegative(group?.["snap_usage_compressed_bytes"]);
  const groupUsed: number | null =
    groupVolUsed !== null || groupSnapUsed !== null
      ? (groupVolUsed || 0) + (groupSnapUsed || 0)
      : nonNegative(group?.["usage"]);

  const totalBytes: number | null = groupTotal ?? (sawTotal ? sumTotal : null);
  const snapshotUsedBytes: number | null =
    groupSnapUsed ?? (sawSnap ? sumSnap : null);
  const usedBytes: number | null =
    groupUsed ??
    (sawUsed
      ? sumUsed
      : totalBytes !== null && sawAvail
        ? Math.max(0, totalBytes - sumAvail)
        : null);
  const freeBytes: number | null =
    totalBytes !== null && usedBytes !== null
      ? Math.max(0, totalBytes - usedBytes)
      : sawAvail
        ? sumAvail
        : null;
  const usedPercent: number | null =
    totalBytes !== null && totalBytes > 0 && usedBytes !== null
      ? Math.round((usedBytes / totalBytes) * 10000) / 100
      : null;

  const compressionRatio: number | null =
    validRatio(group?.["compression_ratio"]) ??
    validRatio(group?.["savings_compression"]) ??
    validRatio(leader?.["vol_compression"]);
  const dedupeRatio: number | null =
    validRatio(group?.["dedupe_ratio"]) ??
    validRatio(group?.["savings_dedupe"]);
  let dataReductionRatio: number | null =
    validRatio(group?.["data_reduction_ratio"]) ??
    validRatio(group?.["savings_data_reduction"]);

  if (dataReductionRatio === null) {
    const uncompVol: number | null = nonNegative(
      group?.["vol_usage_uncompressed_bytes"],
    );
    const uncompSnap: number | null = nonNegative(
      group?.["snap_usage_uncompressed_bytes"],
    );
    if (
      (uncompVol !== null || uncompSnap !== null) &&
      usedBytes !== null &&
      usedBytes > 0
    ) {
      dataReductionRatio = validRatio(
        ((uncompVol || 0) + (uncompSnap || 0)) / usedBytes,
      );
    } else if (compressionRatio !== null && dedupeRatio !== null) {
      dataReductionRatio = validRatio(compressionRatio * dedupeRatio);
    } else {
      dataReductionRatio = compressionRatio ?? dedupeRatio;
    }
  }

  return {
    identity: {
      identifier,
      groupId,
      serialNumber,
      name: rawName || identifier,
      model,
      osVersion,
      arrayCount: Math.max(arrays.length, 1),
    },
    capacity: {
      totalBytes,
      usedBytes,
      freeBytes,
      snapshotUsedBytes,
      usedPercent,
      dataReductionRatio,
      compressionRatio,
      dedupeRatio,
    },
  };
}

export function readPool(raw: JSONObject): HpeNimblePool | null {
  const name: string | null = toText(raw["name"]);
  if (!name) {
    return null;
  }

  const totalBytes: number | null = nonNegative(raw["capacity"]);
  const usedBytes: number | null = nonNegative(raw["usage"]);
  const freeBytes: number | null = nonNegative(raw["free_space"]);
  const resolvedUsed: number | null =
    usedBytes ??
    (totalBytes !== null && freeBytes !== null
      ? Math.max(0, totalBytes - freeBytes)
      : null);
  const usedPercent: number | null =
    totalBytes !== null && totalBytes > 0 && resolvedUsed !== null
      ? Math.round((resolvedUsed / totalBytes) * 10000) / 100
      : null;

  const usageValid: boolean | null = toBool(raw["usage_valid"]);
  const status: string = usageValid === false ? "degraded" : "online";

  return {
    name,
    status,
    allFlash: toBool(raw["all_flash"]),
    dedupeEnabled: toBool(raw["dedupe_enabled"]),
    totalBytes,
    usedBytes: resolvedUsed,
    usedPercent,
    volumeCount: Math.round(nonNegative(raw["vol_count"]) || 0),
  };
}

export function readVolume(raw: JSONObject): HpeNimbleVolume | null {
  const name: string | null = toText(raw["name"]);
  if (!name) {
    return null;
  }

  const sizeMiB: number | null = nonNegative(raw["size"]);
  const capacityBytes: number | null =
    sizeMiB !== null ? Math.round(sizeMiB * MIB_TO_BYTES) : null;

  const volUsed: number | null = nonNegative(raw["vol_usage_compressed_bytes"]);
  const snapUsed: number | null = nonNegative(
    raw["snap_usage_compressed_bytes"],
  );
  const totalUsage: number | null =
    nonNegative(raw["total_usage_bytes"]) ??
    (volUsed !== null || snapUsed !== null
      ? (volUsed || 0) + (snapUsed || 0)
      : null);

  let drr: number | null =
    validRatio(raw["data_reduction_ratio"]) ??
    validRatio(raw["compression_ratio"]);
  if (drr === null && volUsed !== null && volUsed > 0) {
    const uncomp: number | null = nonNegative(
      raw["vol_usage_uncompressed_bytes"],
    );
    if (uncomp !== null && uncomp > 0) {
      drr = validRatio(uncomp / volUsed);
    }
  }

  const rawVolState: string | null = toText(raw["vol_state"]);
  const online: boolean | null = toBool(raw["online"]);
  const status: string = rawVolState
    ? rawVolState.toLowerCase()
    : online === false
      ? "offline"
      : "online";

  const thinly: boolean | null = toBool(raw["thinly_provisioned"]);
  const dedupe: boolean | null = toBool(raw["dedupe_enabled"]);
  const provParts: Array<string> = [thinly === false ? "Thick" : "Thin"];
  if (dedupe === true) {
    provParts.push("Dedup");
  }

  const stats: JSONObject | null = isJsonObject(raw["avg_stats_last_5mins"])
    ? (raw["avg_stats_last_5mins"] as JSONObject)
    : null;

  const mappedSet: Set<string> = new Set();
  if (Array.isArray(raw["access_control_records"])) {
    for (const acl of raw["access_control_records"] as JSONArray) {
      if (!isJsonObject(acl)) {
        continue;
      }
      const igName: string | null = toText(acl["initiator_group_name"]);
      if (igName) {
        mappedSet.add(igName);
      }
    }
  }

  return {
    name,
    serialNumber: toText(raw["serial_number"]),
    pool: toText(raw["pool_name"]),
    status,
    provisioningType: provParts.join(" · "),
    perfPolicy: toText(raw["perfpolicy_name"]),
    capacityBytes,
    usedBytes: totalUsage,
    snapshotUsedBytes: snapUsed,
    dataReductionRatio: drr,
    readLatencyUsec: stats ? nonNegative(stats["read_latency"]) : null,
    writeLatencyUsec: stats ? nonNegative(stats["write_latency"]) : null,
    readIops: stats ? nonNegative(stats["read_iops"]) : null,
    writeIops: stats ? nonNegative(stats["write_iops"]) : null,
    readBytesPerSec: stats ? nonNegative(stats["read_throughput"]) : null,
    writeBytesPerSec: stats ? nonNegative(stats["write_throughput"]) : null,
    mappedInitiatorGroups: Array.from(mappedSet),
  };
}

export function aggregateArrayPerformance(
  volumes: Array<HpeNimbleVolume>,
): HpeNimbleArrayPerf | null {
  let sawStats: boolean = false;
  let readIops: number = 0;
  let writeIops: number = 0;
  let readBytesPerSec: number = 0;
  let writeBytesPerSec: number = 0;
  let weightedReadLatency: number = 0;
  let readLatencyWeight: number = 0;
  let weightedWriteLatency: number = 0;
  let writeLatencyWeight: number = 0;
  let unweightedReadSum: number = 0;
  let unweightedReadCount: number = 0;
  let unweightedWriteSum: number = 0;
  let unweightedWriteCount: number = 0;

  for (const vol of volumes) {
    if (
      vol.readIops === null &&
      vol.writeIops === null &&
      vol.readLatencyUsec === null &&
      vol.writeLatencyUsec === null &&
      vol.readBytesPerSec === null &&
      vol.writeBytesPerSec === null
    ) {
      continue;
    }
    sawStats = true;
    const rIops: number = vol.readIops || 0;
    const wIops: number = vol.writeIops || 0;
    readIops += rIops;
    writeIops += wIops;
    readBytesPerSec += vol.readBytesPerSec || 0;
    writeBytesPerSec += vol.writeBytesPerSec || 0;

    if (vol.readLatencyUsec !== null) {
      if (rIops > 0) {
        weightedReadLatency += vol.readLatencyUsec * rIops;
        readLatencyWeight += rIops;
      }
      unweightedReadSum += vol.readLatencyUsec;
      unweightedReadCount++;
    }
    if (vol.writeLatencyUsec !== null) {
      if (wIops > 0) {
        weightedWriteLatency += vol.writeLatencyUsec * wIops;
        writeLatencyWeight += wIops;
      }
      unweightedWriteSum += vol.writeLatencyUsec;
      unweightedWriteCount++;
    }
  }

  if (!sawStats) {
    return null;
  }

  const readLatencyUsec: number | null =
    readLatencyWeight > 0
      ? Math.round((weightedReadLatency / readLatencyWeight) * 100) / 100
      : unweightedReadCount > 0
        ? Math.round((unweightedReadSum / unweightedReadCount) * 100) / 100
        : null;
  const writeLatencyUsec: number | null =
    writeLatencyWeight > 0
      ? Math.round((weightedWriteLatency / writeLatencyWeight) * 100) / 100
      : unweightedWriteCount > 0
        ? Math.round((unweightedWriteSum / unweightedWriteCount) * 100) / 100
        : null;

  return {
    readLatencyUsec,
    writeLatencyUsec,
    readIops: Math.round(readIops * 100) / 100,
    writeIops: Math.round(writeIops * 100) / 100,
    readBytesPerSec: Math.round(readBytesPerSec),
    writeBytesPerSec: Math.round(writeBytesPerSec),
  };
}

export function countVolumesByInitiatorGroup(
  volumes: Array<HpeNimbleVolume>,
): Map<string, number> {
  const counts: Map<string, number> = new Map();
  for (const vol of volumes) {
    for (const ig of vol.mappedInitiatorGroups) {
      counts.set(ig, (counts.get(ig) || 0) + 1);
    }
  }
  return counts;
}

export function readHost(
  raw: JSONObject,
  volumeCounts: Map<string, number>,
): HpeNimbleHost | null {
  const name: string | null = toText(raw["name"]);
  if (!name) {
    return null;
  }

  const iscsiCount: number = Array.isArray(raw["iscsi_initiators"])
    ? (raw["iscsi_initiators"] as JSONArray).length
    : 0;
  const fcCount: number = Array.isArray(raw["fc_initiators"])
    ? (raw["fc_initiators"] as JSONArray).length
    : 0;
  const initiatorCount: number = iscsiCount + fcCount;

  const rawProto: string = (toText(raw["access_protocol"]) || "").toLowerCase();
  const protocol: string | null =
    rawProto === "fc"
      ? "FC"
      : rawProto === "iscsi"
        ? "iSCSI"
        : rawProto
          ? rawProto.toUpperCase()
          : fcCount > 0
            ? "FC"
            : iscsiCount > 0
              ? "iSCSI"
              : null;

  return {
    name,
    protocol,
    initiatorCount,
    volumeCount: volumeCounts.get(name) || 0,
    status: "online",
  };
}

function isNimbleHealthOk(value: string | null): boolean {
  if (!value) {
    return true;
  }
  const lower: string = value.trim().toLowerCase();
  return (
    lower === "ok" ||
    lower === "okay" ||
    lower === "normal" ||
    lower === "power_ok" ||
    lower === "power_okay" ||
    lower === "fan_ok" ||
    lower === "fan_okay" ||
    lower === "temp_ok" ||
    lower === "temperature_ok" ||
    lower === "temperature_okay" ||
    lower === "not_applicable" ||
    lower === "na"
  );
}

function maxSensorTemperature(sensors: unknown): number | null {
  if (!Array.isArray(sensors)) {
    return null;
  }
  let maxTemp: number | null = null;
  for (const sensor of sensors as JSONArray) {
    if (!isJsonObject(sensor)) {
      continue;
    }
    const temp: number | null =
      validTemperature(sensor["current_value"]) ??
      validTemperature(sensor["value"]) ??
      validTemperature(sensor["temperature"]);
    if (temp !== null && (maxTemp === null || temp > maxTemp)) {
      maxTemp = temp;
    }
  }
  return maxTemp;
}

const CONTROLLER_PREFIX_PATTERN: RegExp = /^controller\b/i;
const FAILURE_KEYWORD_PATTERN: RegExp = /fail|crit/i;

export function readController(
  raw: JSONObject,
  multiArray: boolean,
): HpeNimbleController | null {
  const shortName: string | null =
    toText(raw["name"]) || toText(raw["ctrlr_side"]);
  if (!shortName) {
    return null;
  }
  const arrayName: string | null = toText(raw["array_name"]);
  const baseName: string = CONTROLLER_PREFIX_PATTERN.test(shortName)
    ? shortName
    : `Controller ${shortName}`;
  const name: string =
    multiArray && arrayName ? `${arrayName} / ${baseName}` : baseName;

  const rawState: string = (toText(raw["state"]) || "active").toLowerCase();
  const issues: Array<string> = [];

  const powerStatus: string | null = toText(raw["power_status"]);
  if (powerStatus && !isNimbleHealthOk(powerStatus)) {
    issues.push(`power: ${powerStatus}`);
  }
  const fanStatus: string | null = toText(raw["fan_status"]);
  if (fanStatus && !isNimbleHealthOk(fanStatus)) {
    issues.push(`fan: ${fanStatus}`);
  }
  const tempStatus: string | null = toText(raw["temp_status"]);
  if (tempStatus && !isNimbleHealthOk(tempStatus)) {
    issues.push(`temp: ${tempStatus}`);
  }
  const nvdimmStatus: string | null =
    toText(raw["nvdimm_status"]) ||
    toText(raw["nvdimm_battery_status"]) ||
    toText(raw["battery_status"]);
  if (nvdimmStatus && !isNimbleHealthOk(nvdimmStatus)) {
    issues.push(`nvdimm: ${nvdimmStatus}`);
  }

  const badState: boolean =
    rawState !== "active" && rawState !== "standby" && rawState !== "online";
  const isUnhealthy: boolean = badState || issues.length > 0;

  let status: string;
  if (rawState === "none" || rawState === "offline" || rawState === "failed") {
    status = "offline";
  } else if (
    issues.some((i: string) => {
      return FAILURE_KEYWORD_PATTERN.test(i);
    })
  ) {
    status = "failed";
  } else if (isUnhealthy) {
    status = rawState === "solo" ? "solo" : "degraded";
  } else {
    status = rawState;
  }

  const stateLabel: string =
    rawState.charAt(0).toUpperCase() + rawState.slice(1);
  const statusDetail: string =
    issues.length > 0 ? `${stateLabel} · ${issues.join(", ")}` : stateLabel;

  return {
    name,
    arrayName,
    status,
    statusDetail,
    model: toText(raw["model"]),
    osVersion: parseNimbleOsVersion(toText(raw["version"])),
    temperatureCelsius: maxSensorTemperature(raw["temperature_sensors"]),
    isUnhealthy,
  };
}

export function readDisk(
  raw: JSONObject,
  multiArray: boolean,
): HpeNimbleDisk | null {
  const slot: string | null = toText(raw["slot"]);
  const serial: string | null = toText(raw["serial"]);
  const idText: string | null = toText(raw["id"]);
  const arrayName: string | null = toText(raw["array_name"]);
  const shelfLoc: string | null = toText(raw["shelf_location"]);

  const baseLabel: string | null = slot
    ? shelfLoc
      ? `${shelfLoc} Slot ${slot}`
      : `Slot ${slot}`
    : serial || idText;
  if (!baseLabel) {
    return null;
  }
  const name: string =
    multiArray && arrayName ? `${arrayName} / ${baseLabel}` : baseLabel;

  const rawState: string = (toText(raw["state"]) || "in use").toLowerCase();
  const raidState: string = (toText(raw["raid_state"]) || "okay").toLowerCase();

  const criticalDiskStates: ReadonlyArray<string> = [
    "failed",
    "t_fail",
    "removed",
    "absent",
    "faulty",
  ];
  const warningDiskStates: ReadonlyArray<string> = [
    "foreign",
    "degraded",
    "resynchronizing",
    "rebuilding",
  ];

  let status: string;
  let isUnhealthy: boolean = false;
  if (
    criticalDiskStates.includes(rawState) ||
    criticalDiskStates.includes(raidState)
  ) {
    status =
      rawState === "in use" || rawState === "valid" ? raidState : rawState;
    isUnhealthy = true;
  } else if (
    warningDiskStates.includes(rawState) ||
    warningDiskStates.includes(raidState)
  ) {
    status =
      rawState === "in use" || rawState === "valid" ? raidState : rawState;
    isUnhealthy = true;
  } else {
    status =
      rawState === "valid" || rawState === "in use" ? "online" : rawState;
  }

  const rawType: string | null = toText(raw["type"]);
  const isDfc: boolean | null = toBool(raw["is_dfc"]);
  const diskType: string | null = rawType
    ? `${rawType.toUpperCase()}${isDfc ? " Cache" : ""}`
    : null;

  const statusDetail: string | null =
    raidState && raidState !== "n/a" ? `RAID: ${raidState}` : null;

  return {
    name,
    arrayName,
    status,
    statusDetail,
    diskType,
    capacityBytes: nonNegative(raw["size"]),
    model: toText(raw["model"]),
    firmware: toText(raw["firmware_version"]),
    position: shelfLoc
      ? slot
        ? `${shelfLoc} Slot ${slot}`
        : shelfLoc
      : slot
        ? `Slot ${slot}`
        : null,
    temperatureCelsius: validTemperature(raw["temperature"]),
    isUnhealthy,
  };
}

export function readShelf(
  raw: JSONObject,
  multiArray: boolean,
): HpeNimbleShelf | null {
  const shelfSerial: string | null = toText(raw["shelf_serial"]);
  const idText: string | null = toText(raw["id"]);
  const chassisType: string | null = toText(raw["chassis_type"]);
  const arrayName: string | null = toText(raw["array_name"]);

  const baseName: string | null = shelfSerial
    ? `Shelf ${shelfSerial}`
    : idText
      ? `Shelf ${idText}`
      : null;
  if (!baseName) {
    return null;
  }
  const name: string =
    multiArray && arrayName ? `${arrayName} / ${baseName}` : baseName;

  const rawStatus: string | null = toText(raw["status"]);
  const psuStatus: string | null = toText(raw["psu_overall_status"]);
  const fanStatus: string | null = toText(raw["fan_overall_status"]);
  const tempStatus: string | null = toText(raw["temp_overall_status"]);

  const issues: Array<string> = [];
  if (rawStatus && !isNimbleHealthOk(rawStatus)) {
    issues.push(rawStatus);
  }
  if (psuStatus && !isNimbleHealthOk(psuStatus)) {
    issues.push(`PSU: ${psuStatus}`);
  }
  if (fanStatus && !isNimbleHealthOk(fanStatus)) {
    issues.push(`Fan: ${fanStatus}`);
  }
  if (tempStatus && !isNimbleHealthOk(tempStatus)) {
    issues.push(`Temp: ${tempStatus}`);
  }

  let peakTemp: number | null = null;
  if (Array.isArray(raw["ctrlrs"])) {
    for (const ctrl of raw["ctrlrs"] as JSONArray) {
      if (!isJsonObject(ctrl)) {
        continue;
      }
      const temp: number | null = maxSensorTemperature(ctrl["ctrlr_sensors"]);
      if (temp !== null && (peakTemp === null || temp > peakTemp)) {
        peakTemp = temp;
      }
    }
  }

  const isUnhealthy: boolean = issues.length > 0;
  const status: string = isUnhealthy
    ? issues.some((i: string) => {
        return FAILURE_KEYWORD_PATTERN.test(i);
      })
      ? "failed"
      : "degraded"
    : "online";

  return {
    name,
    arrayName,
    status,
    statusDetail: issues.length > 0 ? issues.join(", ") : chassisType,
    model: toText(raw["model_ext"]) || toText(raw["model"]),
    position: chassisType,
    temperatureCelsius: peakTemp,
    isUnhealthy,
  };
}

function parseNimbleLinkSpeedBytesPerSec(value: unknown): number | null {
  const num: number | null = toNumber(value);
  if (num !== null && num > 0) {
    return num >= 1000
      ? Math.round(num * MBPS_TO_BYTES_PER_SEC)
      : Math.round(num * GBPS_TO_BYTES_PER_SEC);
  }
  const text: string | null = toText(value);
  if (!text) {
    return null;
  }
  const mbMatch: RegExpMatchArray | null = text.match(/(\d+)\s*M(?:bps)?/i);
  if (mbMatch) {
    return Math.round(Number(mbMatch[1]) * MBPS_TO_BYTES_PER_SEC);
  }
  const gbMatch: RegExpMatchArray | null = text.match(/(\d+)\s*G(?:bps)?/i);
  if (gbMatch) {
    return Math.round(Number(gbMatch[1]) * GBPS_TO_BYTES_PER_SEC);
  }
  return null;
}

export function readNetworkInterface(
  raw: JSONObject,
  multiArray: boolean,
): HpeNimblePort | null {
  const nicName: string | null = toText(raw["name"]);
  if (!nicName) {
    return null;
  }
  const present: boolean | null =
    toBool(raw["is_present"]) ?? toBool(raw["present"]);
  if (present === false) {
    return null;
  }

  const arrayName: string | null = toText(raw["array_name"]);
  const controllerName: string | null = toText(raw["controller_name"]);
  const baseName: string = controllerName
    ? `${controllerName}:${nicName}`
    : nicName;
  const name: string =
    multiArray && arrayName ? `${arrayName} / ${baseName}` : baseName;

  const ipList: JSONArray = Array.isArray(raw["ip_list"])
    ? (raw["ip_list"] as JSONArray)
    : [];
  const nicType: string | null = toText(raw["nic_type"]);
  const inUse: boolean =
    ipList.length > 0 || (nicType || "").toLowerCase() === "mgmt";

  const rawLink: string = (toText(raw["link_status"]) || "").toLowerCase();
  const isUp: boolean =
    rawLink === "link_status_up" || rawLink === "up" || rawLink === "online";
  const isDown: boolean =
    rawLink === "link_status_down" ||
    rawLink === "down" ||
    rawLink === "offline";

  const status: string = isUp
    ? "up"
    : isDown
      ? inUse
        ? "down"
        : "unused"
      : inUse
        ? "unknown"
        : "unused";

  return {
    name,
    arrayName,
    status,
    protocol: "Ethernet",
    portType: nicType,
    inUse,
    speedBytesPerSec: parseNimbleLinkSpeedBytesPerSec(
      raw["link_speed"] ?? raw["max_link_speed"],
    ),
    isOffline: inUse && isDown,
  };
}

export function readFibreChannelPort(
  raw: JSONObject,
  multiArray: boolean,
): HpeNimblePort | null {
  const portName: string | null = toText(raw["name"]) || toText(raw["id"]);
  if (!portName) {
    return null;
  }

  const arrayName: string | null = toText(raw["array_name"]);
  const controllerName: string | null = toText(raw["controller_name"]);
  const baseName: string = controllerName
    ? `${controllerName}:${portName}`
    : portName;
  const name: string =
    multiArray && arrayName ? `${arrayName} / ${baseName}` : baseName;

  const linkInfo: JSONObject | null = isJsonObject(raw["link_info"])
    ? (raw["link_info"] as JSONObject)
    : null;
  const opStatus: string = (
    toText(linkInfo?.["operational_status"]) || ""
  ).toLowerCase();
  const online: boolean | null = toBool(raw["online"]);

  const isUp: boolean =
    opStatus.includes("operational") && !opStatus.includes("non");
  const isDown: boolean =
    opStatus.includes("link_down") ||
    opStatus.includes("offline") ||
    opStatus.includes("down") ||
    opStatus.includes("fault");

  // Only flag FC ports explicitly configured online whose physical link dropped.
  const inUse: boolean = online === true || isUp;
  const status: string = isUp
    ? "up"
    : online === false
      ? "unused"
      : isDown
        ? "down"
        : "unknown";

  return {
    name,
    arrayName,
    status,
    protocol: "FC",
    portType: "Target",
    inUse,
    speedBytesPerSec: parseNimbleLinkSpeedBytesPerSec(
      linkInfo?.["link_speed"] ?? linkInfo?.["max_link_speed"],
    ),
    isOffline: inUse && isDown,
  };
}

export function readReplicationPartner(
  raw: JSONObject,
): HpeNimbleReplicationPartner | null {
  const name: string | null = toText(raw["name"]);
  if (!name) {
    return null;
  }

  const isAlive: boolean | null = toBool(raw["is_alive"]);
  const paused: boolean = toBool(raw["paused"]) === true;
  const syncError: string | null = toText(raw["last_sync_error"]);
  const keepaliveError: string | null = toText(raw["last_keepalive_error"]);
  const errorDetail: string | null = syncError || keepaliveError;

  let status: string;
  let isUnhealthy: boolean = false;
  if (isAlive === false) {
    status = "unreachable";
    isUnhealthy = true;
  } else if (paused) {
    status = "paused";
    isUnhealthy = true;
  } else if (errorDetail) {
    status = "sync_error";
    isUnhealthy = true;
  } else {
    status = "reachable";
  }

  return {
    name,
    target: toText(raw["hostname"]) || toText(raw["repl_hostname"]),
    partnerType: toText(raw["partner_type"]),
    status,
    statusDetail: errorDetail,
    paused,
    isUnhealthy,
  };
}

export function readAlarm(raw: JSONObject): HpeNimbleAlarm | null {
  const status: string = (toText(raw["status"]) || "open").toLowerCase();
  if (status !== "open") {
    return null;
  }
  const ackTime: number | null = toNumber(raw["ack_time"]);
  if (ackTime !== null && ackTime > 0) {
    return null;
  }

  const sev: string = (toText(raw["severity"]) || "").toLowerCase();
  let severity: "critical" | "warning" | null = null;
  if (sev === "critical" || sev === "fatal") {
    severity = "critical";
  } else if (sev === "warning" || sev === "minor") {
    severity = "warning";
  }
  if (!severity) {
    return null;
  }

  const id: string =
    toText(raw["id"]) || toText(raw["curr_onset_event_id"]) || "unknown";
  const category: string | null = toText(raw["category"]);
  const objectName: string | null =
    toText(raw["object_name"]) || toText(raw["array"]);
  const description: string = (
    toText(raw["activity"]) ||
    toText(raw["description"]) ||
    (category ? `Nimble ${category} alarm` : "Nimble alarm")
  ).slice(0, 240);

  return {
    id,
    severity,
    category,
    objectName,
    description,
  };
}
