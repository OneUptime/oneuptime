import HostOtlpMetricBuilder, {
  HostCpuUtilizationSnapshot,
  HostFilesystemSnapshot,
  HostLoadAverageSnapshot,
  HostMemorySnapshot,
  HostMetricsSnapshot,
  HostNetworkInterfaceSnapshot,
  HostOtlpBuildResult,
  HostSwapSnapshot,
} from "./HostOtlpMetricBuilder";
import {
  RawCpuCounters,
  computeCpuUtilizationFromCounters,
} from "./SshHostCollector";
// Repairs net-snmp DES privacy on OpenSSL 3.
import "../Snmp/SnmpDesPrivacyCompat";
import SnmpOidWalker, {
  SnmpOidWalkOutcome,
  SnmpOidWalkSession,
} from "../Snmp/SnmpOidWalker";
import IP from "Common/Types/IP/IP";
import HostCollectionErrorCode from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionProtocol from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "Common/Types/HostCollection/HostCredentialAuthMethod";
import {
  HostCollectionCredentials,
  HostCollectionJob,
  HostCollectionOptions,
  HostCollectionReport,
  HostCollectionSummary,
  HostConnectionTestJob,
  HostConnectionTestReport,
} from "Common/Types/HostCollection/HostProbeCollection";
import SnmpAuthProtocol, {
  SnmpAuthProtocolUtil,
} from "Common/Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol, {
  SnmpPrivProtocolUtil,
} from "Common/Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import OldestKeyMap from "Common/Utils/OldestKeyMap";
import SnmpSecurityLevel, {
  SnmpSecurityLevelUtil,
} from "Common/Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import snmp from "net-snmp";

/*
 * Read-only SNMP (v2c / v3) agentless host collector (#13573).
 *
 * Polls standard HOST-RESOURCES-MIB, UCD-SNMP-MIB (when available),
 * SNMPv2-MIB, and IF-MIB OIDs and emits standard OpenTelemetry host metrics
 * via HostOtlpMetricBuilder so SNMP-monitored Linux, Windows, BSD, Solaris,
 * AIX, and NAS hosts work with every OneUptime Host page and alert template.
 */

const SNMP_REQUEST_TIMEOUT_MS: number = 6_000;
const SNMP_WALK_BUDGET_MS: number = 10_000;
const SNMP_WALK_MAX_OIDS: number = 1_500;
const MAX_CACHED_SNMP_HOSTS: number = 2_000;
const MAX_DELTA_AGE_MS: number = 15 * 60 * 1000;

// SNMPv2-MIB system scalars
const OID_SYS_DESCR: string = "1.3.6.1.2.1.1.1.0";
const OID_SYS_UPTIME: string = "1.3.6.1.2.1.1.3.0";
const OID_SYS_NAME: string = "1.3.6.1.2.1.1.5.0";

// HOST-RESOURCES-MIB scalars & tables
const OID_HR_SYSTEM_UPTIME: string = "1.3.6.1.2.1.25.1.1.0";
const OID_HR_SYSTEM_PROCESSES: string = "1.3.6.1.2.1.25.1.6.0";
const OID_HR_STORAGE_TABLE: string = "1.3.6.1.2.1.25.2.3.1";
const OID_HR_PROCESSOR_LOAD: string = "1.3.6.1.2.1.25.3.3.1.2";

// hrStorageTypes
const STORAGE_TYPE_RAM: string = "1.3.6.1.2.1.25.2.1.2";
const STORAGE_TYPE_VIRTUAL_MEM: string = "1.3.6.1.2.1.25.2.1.3";
const STORAGE_TYPE_FIXED_DISK: string = "1.3.6.1.2.1.25.2.1.4";

// UCD-SNMP-MIB (optional: Linux/BSD net-snmpd)
const OID_UCD_MEM_TOTAL_SWAP: string = "1.3.6.1.4.1.2021.4.3.0";
const OID_UCD_MEM_AVAIL_SWAP: string = "1.3.6.1.4.1.2021.4.4.0";
const OID_UCD_MEM_TOTAL_REAL: string = "1.3.6.1.4.1.2021.4.5.0";
const OID_UCD_MEM_AVAIL_REAL: string = "1.3.6.1.4.1.2021.4.6.0";
const OID_UCD_MEM_BUFFER: string = "1.3.6.1.4.1.2021.4.14.0";
const OID_UCD_MEM_CACHED: string = "1.3.6.1.4.1.2021.4.15.0";

const OID_UCD_LOAD_1M: string = "1.3.6.1.4.1.2021.10.1.3.1";
const OID_UCD_LOAD_5M: string = "1.3.6.1.4.1.2021.10.1.3.2";
const OID_UCD_LOAD_15M: string = "1.3.6.1.4.1.2021.10.1.3.3";

const OID_UCD_CPU_RAW_USER: string = "1.3.6.1.4.1.2021.11.50.0";
const OID_UCD_CPU_RAW_NICE: string = "1.3.6.1.4.1.2021.11.51.0";
const OID_UCD_CPU_RAW_SYSTEM: string = "1.3.6.1.4.1.2021.11.52.0";
const OID_UCD_CPU_RAW_IDLE: string = "1.3.6.1.4.1.2021.11.53.0";
const OID_UCD_CPU_RAW_WAIT: string = "1.3.6.1.4.1.2021.11.54.0";
const OID_UCD_CPU_RAW_IRQ: string = "1.3.6.1.4.1.2021.11.56.0";
const OID_UCD_CPU_RAW_SOFTIRQ: string = "1.3.6.1.4.1.2021.11.61.0";
const OID_UCD_CPU_RAW_STEAL: string = "1.3.6.1.4.1.2021.11.64.0";

// IF-MIB
const OID_IF_DESCR: string = "1.3.6.1.2.1.2.2.1.2";
const OID_IF_TYPE: string = "1.3.6.1.2.1.2.2.1.3";
const OID_IF_IN_OCTETS: string = "1.3.6.1.2.1.2.2.1.10";
const OID_IF_OUT_OCTETS: string = "1.3.6.1.2.1.2.2.1.16";
const OID_IF_X_NAME: string = "1.3.6.1.2.1.31.1.1.1.1";
const OID_IF_X_HC_IN_OCTETS: string = "1.3.6.1.2.1.31.1.1.1.6";
const OID_IF_X_HC_OUT_OCTETS: string = "1.3.6.1.2.1.31.1.1.1.10";

const PSEUDO_MOUNT_PREFIXES: ReadonlyArray<string> = [
  "/proc",
  "/sys",
  "/dev",
  "/run",
  "/snap/",
  "/var/lib/docker/overlay2/",
  "/var/lib/containerd/",
];

const ARCH_X86_64: RegExp = /\b(x86_64|amd64|x64)\b/i;
const ARCH_ARM64: RegExp = /\b(aarch64|arm64)\b/i;

export interface SnmpHostClient {
  getScalars: (oids: Array<string>) => Promise<Map<string, snmp.Varbind>>;
  walkSubtree: (rootOid: string) => Promise<Array<snmp.Varbind>>;
  close: () => void;
}

interface SnmpHostCacheEntry {
  collectedAtMs: number;
  cpuCounters?: RawCpuCounters | undefined;
  counterStartTimeMs: number;
}

// Bounded: the oldest host's sample is let go first (OldestKeyMap).
const snmpHostCache: OldestKeyMap<string, SnmpHostCacheEntry> =
  new OldestKeyMap();

export function resetSnmpHostCollectorState(): void {
  snmpHostCache.clear();
}

function setSnmpCache(hostId: string, entry: SnmpHostCacheEntry): void {
  if (
    !snmpHostCache.has(hostId) &&
    snmpHostCache.size >= MAX_CACHED_SNMP_HOSTS
  ) {
    const oldestKey: string | undefined = snmpHostCache.oldestKey();

    if (oldestKey !== undefined) {
      snmpHostCache.delete(oldestKey);
    }
  }

  snmpHostCache.set(hostId, entry);
}

function varbindToString(vb: snmp.Varbind | undefined): string | undefined {
  if (!vb || snmp.isVarbindError(vb)) {
    return undefined;
  }

  const val: unknown = vb.value;

  if (Buffer.isBuffer(val)) {
    return val.toString("utf8").replace(/\0/g, "").trim();
  }

  if (typeof val === "string") {
    return val.trim();
  }

  if (typeof val === "number" && Number.isFinite(val)) {
    return String(val);
  }

  return undefined;
}

function varbindToNumber(vb: snmp.Varbind | undefined): number | undefined {
  if (!vb || snmp.isVarbindError(vb)) {
    return undefined;
  }

  const val: unknown = vb.value;

  if (typeof val === "number") {
    return Number.isFinite(val) ? val : undefined;
  }

  if (Buffer.isBuffer(val)) {
    // 64-bit Counter64 comes back as big-endian Buffer in net-snmp.
    if (val.length <= 8) {
      let acc: bigint = BigInt(0);

      for (let i: number = 0; i < val.length; i++) {
        acc = (acc << BigInt(8)) | BigInt(val[i]!);
      }

      const num: number = Number(acc);
      return Number.isFinite(num) ? num : undefined;
    }

    const parsedText: number = Number(val.toString("utf8").trim());
    return Number.isFinite(parsedText) ? parsedText : undefined;
  }

  if (typeof val === "string") {
    const parsed: number = Number(val.trim());
    return Number.isFinite(parsed) ? parsed : undefined;
  }

  return undefined;
}

export function inferOsFromSysDescr(sysDescr: string | undefined): {
  osType: string;
  arch?: string | undefined;
} {
  const lower: string = (sysDescr || "").toLowerCase();
  let osType: string = "linux";

  if (lower.includes("windows")) {
    osType = "windows";
  } else if (lower.includes("freebsd")) {
    osType = "freebsd";
  } else if (lower.includes("openbsd")) {
    osType = "openbsd";
  } else if (lower.includes("darwin") || lower.includes("macos")) {
    osType = "darwin";
  } else if (lower.includes("sunos") || lower.includes("solaris")) {
    osType = "solaris";
  } else if (lower.includes("aix")) {
    osType = "aix";
  } else if (lower.includes("vmware esxi")) {
    osType = "linux";
  }

  let arch: string | undefined = undefined;

  if (ARCH_X86_64.test(sysDescr || "")) {
    arch = "x86_64";
  } else if (ARCH_ARM64.test(sysDescr || "")) {
    arch = "arm64";
  }

  return { osType, arch };
}

function mapV3SecurityLevel(level: SnmpSecurityLevel): snmp.SecurityLevel {
  switch (level) {
    case SnmpSecurityLevel.AuthNoPriv:
      return snmp.SecurityLevel.authNoPriv;
    case SnmpSecurityLevel.AuthPriv:
      return snmp.SecurityLevel.authPriv;
    default:
      return snmp.SecurityLevel.noAuthNoPriv;
  }
}

function mapV3AuthProtocol(
  protocol: SnmpAuthProtocol | undefined,
): snmp.AuthProtocols {
  const parsed: SnmpAuthProtocol =
    SnmpAuthProtocolUtil.parse(protocol) || SnmpAuthProtocol.SHA;

  switch (parsed) {
    case SnmpAuthProtocol.MD5:
      return snmp.AuthProtocols.md5;
    case SnmpAuthProtocol.SHA256:
      return snmp.AuthProtocols.sha256;
    case SnmpAuthProtocol.SHA512:
      return snmp.AuthProtocols.sha512;
    default:
      return snmp.AuthProtocols.sha;
  }
}

function mapV3PrivProtocol(
  protocol: SnmpPrivProtocol | undefined,
): snmp.PrivProtocols {
  const parsed: SnmpPrivProtocol =
    SnmpPrivProtocolUtil.parse(protocol) || SnmpPrivProtocol.AES;

  switch (parsed) {
    case SnmpPrivProtocol.DES:
      return snmp.PrivProtocols.des;
    case SnmpPrivProtocol.AES256:
      return snmp.PrivProtocols.aes256b;
    default:
      return snmp.PrivProtocols.aes;
  }
}

export function classifySnmpError(err: unknown): {
  errorCode: HostCollectionErrorCode;
  errorMessage: string;
} {
  const errorObj: Error & { code?: string | undefined } =
    err instanceof Error ? err : new Error(String(err));
  const msg: string = errorObj.message || "SNMP request failed";
  const lower: string = msg.toLowerCase();
  const code: string = (errorObj.code || "").toUpperCase();

  if (
    lower.includes("usm") ||
    lower.includes("authentication") ||
    lower.includes("authorization") ||
    lower.includes("unknown user") ||
    lower.includes("wrong digest") ||
    lower.includes("decryption")
  ) {
    return {
      errorCode: HostCollectionErrorCode.AuthenticationFailed,
      errorMessage: `SNMPv3 authentication failed: ${msg}`,
    };
  }

  if (
    lower.includes("timed out") ||
    lower.includes("timeout") ||
    code === "ETIMEDOUT"
  ) {
    return {
      errorCode: HostCollectionErrorCode.Timeout,
      errorMessage: `SNMP request timed out (check host reachability, UDP port, and SNMP community/credentials): ${msg}`,
    };
  }

  if (
    code === "ENOTFOUND" ||
    code === "EAI_AGAIN" ||
    code === "EHOSTUNREACH" ||
    code === "ENETUNREACH" ||
    code === "ECONNREFUSED"
  ) {
    return {
      errorCode: HostCollectionErrorCode.Unreachable,
      errorMessage: `Could not reach SNMP host (${code}): ${msg}`,
    };
  }

  return {
    errorCode: HostCollectionErrorCode.ProtocolError,
    errorMessage: msg,
  };
}

export function createNetSnmpHostClient(params: {
  address: string;
  port: number;
  credentials: HostCollectionCredentials;
}): SnmpHostClient {
  const cleanHost: string = params.address.replace(/^\[|\]$/g, "").trim();
  const transport: "udp4" | "udp6" =
    IP.isIP(cleanHost) && new IP(cleanHost).isIPv6() ? "udp6" : "udp4";

  let session: snmp.Session;

  if (params.credentials.authMethod === HostCredentialAuthMethod.SnmpV3) {
    const username: string = (params.credentials.username || "").trim();

    if (!username) {
      throw new Error("SNMPv3 requires a username.");
    }

    const level: SnmpSecurityLevel =
      SnmpSecurityLevelUtil.parse(params.credentials.snmpV3SecurityLevel) ||
      SnmpSecurityLevel.AuthPriv;

    const user: snmp.User = {
      name: username,
      level: mapV3SecurityLevel(level),
    };

    if (
      level === SnmpSecurityLevel.AuthNoPriv ||
      level === SnmpSecurityLevel.AuthPriv
    ) {
      user.authProtocol = mapV3AuthProtocol(
        params.credentials.snmpV3AuthProtocol,
      );
      user.authKey = params.credentials.snmpV3AuthKey || "";
    }

    if (level === SnmpSecurityLevel.AuthPriv) {
      user.privProtocol = mapV3PrivProtocol(
        params.credentials.snmpV3PrivProtocol,
      );
      user.privKey = params.credentials.snmpV3PrivKey || "";
    }

    session = snmp.createV3Session(cleanHost, user, {
      port: params.port,
      timeout: SNMP_REQUEST_TIMEOUT_MS,
      retries: 1,
      version: snmp.Version3,
      transport,
    });
  } else {
    const community: string = (params.credentials.snmpCommunity || "").trim();

    if (!community) {
      throw new Error("SNMPv2c requires a community string.");
    }

    session = snmp.createSession(cleanHost, community, {
      port: params.port,
      timeout: SNMP_REQUEST_TIMEOUT_MS,
      retries: 1,
      version: snmp.Version2c,
      transport,
    });
  }

  return {
    getScalars: (oids: Array<string>): Promise<Map<string, snmp.Varbind>> => {
      return new Promise<Map<string, snmp.Varbind>>(
        (
          resolve: (val: Map<string, snmp.Varbind>) => void,
          reject: (err: Error) => void,
        ) => {
          session.get(
            oids,
            (error: Error | null, varbinds?: Array<snmp.Varbind>) => {
              if (error) {
                reject(error);
                return;
              }

              const map: Map<string, snmp.Varbind> = new Map();

              for (const vb of varbinds || []) {
                if (vb && !snmp.isVarbindError(vb)) {
                  map.set(vb.oid, vb);
                }
              }

              resolve(map);
            },
          );
        },
      );
    },
    walkSubtree: async (rootOid: string): Promise<Array<snmp.Varbind>> => {
      const outcome: SnmpOidWalkOutcome = await SnmpOidWalker.walk(
        session as unknown as SnmpOidWalkSession,
        {
          rootOid,
          maxOids: SNMP_WALK_MAX_OIDS,
          timeBudgetInMs: SNMP_WALK_BUDGET_MS,
          maxRepetitions: 20,
          pauseBetweenRequestsInMs: 0,
          useGetNext: false,
        },
      );

      if (outcome.error && outcome.varbinds.length === 0) {
        throw outcome.error instanceof Error
          ? outcome.error
          : new Error(String(outcome.error));
      }

      return outcome.varbinds;
    },
    close: (): void => {
      try {
        session.close();
      } catch {
        // Ignore close errors.
      }
    },
  };
}

export interface SnmpRawPollData {
  scalars: Map<string, snmp.Varbind>;
  hrProcessorLoad: Array<snmp.Varbind>;
  hrStorage: Array<snmp.Varbind>;
  ifDescr: Array<snmp.Varbind>;
  ifType: Array<snmp.Varbind>;
  ifInOctets: Array<snmp.Varbind>;
  ifOutOctets: Array<snmp.Varbind>;
  ifXName: Array<snmp.Varbind>;
  ifXHcInOctets: Array<snmp.Varbind>;
  ifXHcOutOctets: Array<snmp.Varbind>;
}

function indexBySuffix(
  varbinds: Array<snmp.Varbind>,
  prefix: string,
): Map<string, snmp.Varbind> {
  const map: Map<string, snmp.Varbind> = new Map();
  const dotPrefix: string = prefix.endsWith(".") ? prefix : `${prefix}.`;

  for (const vb of varbinds) {
    if (!vb || snmp.isVarbindError(vb)) {
      continue;
    }

    if (vb.oid.startsWith(dotPrefix)) {
      map.set(vb.oid.slice(dotPrefix.length), vb);
    }
  }

  return map;
}

export function buildSnmpHostSnapshot(params: {
  raw: SnmpRawPollData;
  hostIdentifier: string;
  collectedAtMs: number;
  previousCpuCounters?: RawCpuCounters | undefined;
  counterStartTimeMs?: number | undefined;
  options?: HostCollectionOptions | undefined;
}): {
  snapshot: HostMetricsSnapshot;
  summary: HostCollectionSummary;
  rawCpuCounters?: RawCpuCounters | undefined;
} {
  const scalars: Map<string, snmp.Varbind> = params.raw.scalars;
  const startTimeMs: number = params.counterStartTimeMs ?? params.collectedAtMs;

  const sysDescr: string | undefined = varbindToString(
    scalars.get(OID_SYS_DESCR),
  );
  const sysName: string | undefined = varbindToString(
    scalars.get(OID_SYS_NAME),
  );
  const osInfo: { osType: string; arch?: string | undefined } =
    inferOsFromSysDescr(sysDescr);

  // Prefer hrSystemUptime (OS uptime) over sysUpTime (snmpd uptime).
  const hrUptimeTicks: number | undefined = varbindToNumber(
    scalars.get(OID_HR_SYSTEM_UPTIME),
  );
  const sysUptimeTicks: number | undefined = varbindToNumber(
    scalars.get(OID_SYS_UPTIME),
  );
  const uptimeTicks: number | undefined = hrUptimeTicks ?? sysUptimeTicks;
  const uptimeSeconds: number | undefined =
    uptimeTicks !== undefined ? Math.floor(uptimeTicks / 100) : undefined;

  // Processor count + hrProcessorLoad fallback
  const processorLoads: Array<number> = [];

  for (const vb of params.raw.hrProcessorLoad) {
    const load: number | undefined = varbindToNumber(vb);

    if (load !== undefined && load >= 0 && load <= 100) {
      processorLoads.push(load);
    }
  }

  const cpuCores: number | undefined =
    processorLoads.length > 0 ? processorLoads.length : undefined;

  // CPU utilization: prefer UCD-SNMP raw ticks (accurate user/system/idle/wait/steal), fallback to hrProcessorLoad average.
  const ucdUser: number | undefined = varbindToNumber(
    scalars.get(OID_UCD_CPU_RAW_USER),
  );
  const ucdIdle: number | undefined = varbindToNumber(
    scalars.get(OID_UCD_CPU_RAW_IDLE),
  );
  let rawCpuCounters: RawCpuCounters | undefined = undefined;
  let cpuUtilization: HostCpuUtilizationSnapshot | undefined = undefined;

  if (ucdUser !== undefined && ucdIdle !== undefined) {
    rawCpuCounters = {
      user: ucdUser,
      nice: varbindToNumber(scalars.get(OID_UCD_CPU_RAW_NICE)) ?? 0,
      system: varbindToNumber(scalars.get(OID_UCD_CPU_RAW_SYSTEM)) ?? 0,
      idle: ucdIdle,
      iowait: varbindToNumber(scalars.get(OID_UCD_CPU_RAW_WAIT)) ?? 0,
      irq: varbindToNumber(scalars.get(OID_UCD_CPU_RAW_IRQ)) ?? 0,
      softirq: varbindToNumber(scalars.get(OID_UCD_CPU_RAW_SOFTIRQ)) ?? 0,
      steal: varbindToNumber(scalars.get(OID_UCD_CPU_RAW_STEAL)) ?? 0,
    };

    cpuUtilization = computeCpuUtilizationFromCounters(
      rawCpuCounters,
      params.previousCpuCounters,
    );
  } else if (processorLoads.length > 0) {
    const avgPct: number =
      processorLoads.reduce((a: number, b: number): number => {
        return a + b;
      }, 0) / processorLoads.length;
    const busyRatio: number = Math.min(1, Math.max(0, avgPct / 100));
    cpuUtilization = {
      user: busyRatio,
      system: 0,
      idle: Math.max(0, 1 - busyRatio),
    };
  }

  // Parse hrStorageTable (RAM, Swap, FixedDisks)
  interface StorageRow {
    type?: string | undefined;
    descr?: string | undefined;
    units?: number | undefined;
    size?: number | undefined;
    used?: number | undefined;
  }

  const storageRows: Map<string, StorageRow> = new Map();
  const storagePrefix: string = `${OID_HR_STORAGE_TABLE}.`;

  for (const vb of params.raw.hrStorage) {
    if (!vb || snmp.isVarbindError(vb) || !vb.oid.startsWith(storagePrefix)) {
      continue;
    }

    const tail: string = vb.oid.slice(storagePrefix.length);
    const dotIdx: number = tail.indexOf(".");

    if (dotIdx <= 0) {
      continue;
    }

    const col: string = tail.slice(0, dotIdx);
    const idx: string = tail.slice(dotIdx + 1);
    let row: StorageRow | undefined = storageRows.get(idx);

    if (!row) {
      row = {};
      storageRows.set(idx, row);
    }

    switch (col) {
      case "2":
        row.type = varbindToString(vb);
        break;
      case "3":
        row.descr = varbindToString(vb);
        break;
      case "4":
        row.units = varbindToNumber(vb);
        break;
      case "5":
        row.size = varbindToNumber(vb);
        break;
      case "6":
        row.used = varbindToNumber(vb);
        break;
      default:
        break;
    }
  }

  // Memory: prefer UCD-SNMP (exact buffers/cache breakdown), fallback to hrStorageRam.
  let memory: HostMemorySnapshot | undefined = undefined;
  let swap: HostSwapSnapshot | undefined = undefined;

  const ucdMemTotalKb: number | undefined = varbindToNumber(
    scalars.get(OID_UCD_MEM_TOTAL_REAL),
  );
  const ucdMemAvailKb: number | undefined = varbindToNumber(
    scalars.get(OID_UCD_MEM_AVAIL_REAL),
  );

  if (ucdMemTotalKb && ucdMemTotalKb > 0) {
    const freeKb: number = Math.min(ucdMemTotalKb, ucdMemAvailKb ?? 0);
    const bufferKb: number =
      varbindToNumber(scalars.get(OID_UCD_MEM_BUFFER)) ?? 0;
    const cachedKb: number =
      varbindToNumber(scalars.get(OID_UCD_MEM_CACHED)) ?? 0;
    const usedKb: number = Math.max(
      0,
      ucdMemTotalKb - freeKb - bufferKb - cachedKb,
    );

    memory = {
      totalBytes: ucdMemTotalKb * 1024,
      usedBytes: usedKb * 1024,
      freeBytes: freeKb * 1024,
      bufferedBytes: bufferKb * 1024,
      cachedBytes: cachedKb * 1024,
    };
  }

  const ucdSwapTotalKb: number | undefined = varbindToNumber(
    scalars.get(OID_UCD_MEM_TOTAL_SWAP),
  );
  const ucdSwapAvailKb: number | undefined = varbindToNumber(
    scalars.get(OID_UCD_MEM_AVAIL_SWAP),
  );

  if (ucdSwapTotalKb && ucdSwapTotalKb > 0) {
    const freeKb: number = Math.min(ucdSwapTotalKb, ucdSwapAvailKb ?? 0);
    swap = {
      usedBytes: Math.max(0, ucdSwapTotalKb - freeKb) * 1024,
      freeBytes: freeKb * 1024,
      device: "swap",
    };
  }

  const includeSet: ReadonlySet<string> | null =
    params.options?.includeMountpoints &&
    params.options.includeMountpoints.length > 0
      ? new Set(params.options.includeMountpoints)
      : null;
  const excludeSet: ReadonlySet<string> = new Set(
    params.options?.excludeMountpoints || [],
  );

  const filesystems: Array<HostFilesystemSnapshot> = [];
  const seenMounts: Set<string> = new Set();

  for (const row of storageRows.values()) {
    const units: number = row.units ?? 0;
    const size: number = row.size ?? 0;
    const used: number = row.used ?? 0;

    if (units <= 0 || size <= 0) {
      continue;
    }

    const totalBytes: number = units * size;
    const usedBytes: number = Math.min(totalBytes, Math.max(0, units * used));
    const freeBytes: number = Math.max(0, totalBytes - usedBytes);

    if (row.type === STORAGE_TYPE_RAM && !memory) {
      memory = { totalBytes, usedBytes, freeBytes };
      continue;
    }

    if (row.type === STORAGE_TYPE_VIRTUAL_MEM && !swap) {
      const descrLower: string = (row.descr || "").toLowerCase();

      if (descrLower.includes("swap") || descrLower.includes("virtual")) {
        swap = { usedBytes, freeBytes, device: row.descr || "swap" };
      }

      continue;
    }

    if (row.type === STORAGE_TYPE_FIXED_DISK && row.descr) {
      const mountpoint: string = row.descr.trim();

      if (!mountpoint || seenMounts.has(mountpoint)) {
        continue;
      }

      if (excludeSet.has(mountpoint)) {
        continue;
      }

      if (includeSet && !includeSet.has(mountpoint)) {
        continue;
      }

      if (
        !includeSet &&
        PSEUDO_MOUNT_PREFIXES.some((prefix: string): boolean => {
          return mountpoint === prefix || mountpoint.startsWith(prefix);
        })
      ) {
        continue;
      }

      seenMounts.add(mountpoint);
      filesystems.push({
        mountpoint,
        device: mountpoint,
        totalBytes,
        usedBytes,
        freeBytes,
      });
    }
  }

  // Load average (UCD-SNMP)
  const load1: number | undefined = varbindToNumber(
    scalars.get(OID_UCD_LOAD_1M),
  );
  let loadAverage: HostLoadAverageSnapshot | undefined = undefined;

  if (load1 !== undefined && load1 >= 0) {
    loadAverage = { m1: load1 };
    const load5: number | undefined = varbindToNumber(
      scalars.get(OID_UCD_LOAD_5M),
    );
    const load15: number | undefined = varbindToNumber(
      scalars.get(OID_UCD_LOAD_15M),
    );

    if (load5 !== undefined && load5 >= 0) {
      loadAverage.m5 = load5;
    }

    if (load15 !== undefined && load15 >= 0) {
      loadAverage.m15 = load15;
    }
  }

  // Process count (HOST-RESOURCES-MIB)
  const hrProcs: number | undefined = varbindToNumber(
    scalars.get(OID_HR_SYSTEM_PROCESSES),
  );
  const processCountsByStatus: Record<string, number> | undefined =
    hrProcs !== undefined && hrProcs > 0
      ? { running: Math.round(hrProcs) }
      : undefined;

  // Network interfaces (IF-MIB, preferring 64-bit HC counters)
  const descrByIdx: Map<string, snmp.Varbind> = indexBySuffix(
    params.raw.ifDescr,
    OID_IF_DESCR,
  );
  const typeByIdx: Map<string, snmp.Varbind> = indexBySuffix(
    params.raw.ifType,
    OID_IF_TYPE,
  );
  const in32ByIdx: Map<string, snmp.Varbind> = indexBySuffix(
    params.raw.ifInOctets,
    OID_IF_IN_OCTETS,
  );
  const out32ByIdx: Map<string, snmp.Varbind> = indexBySuffix(
    params.raw.ifOutOctets,
    OID_IF_OUT_OCTETS,
  );
  const xNameByIdx: Map<string, snmp.Varbind> = indexBySuffix(
    params.raw.ifXName,
    OID_IF_X_NAME,
  );
  const hcInByIdx: Map<string, snmp.Varbind> = indexBySuffix(
    params.raw.ifXHcInOctets,
    OID_IF_X_HC_IN_OCTETS,
  );
  const hcOutByIdx: Map<string, snmp.Varbind> = indexBySuffix(
    params.raw.ifXHcOutOctets,
    OID_IF_X_HC_OUT_OCTETS,
  );

  const networkInterfaces: Array<HostNetworkInterfaceSnapshot> = [];
  const allIfIndexes: Set<string> = new Set([
    ...descrByIdx.keys(),
    ...xNameByIdx.keys(),
  ]);

  for (const idx of allIfIndexes) {
    const ifType: number | undefined = varbindToNumber(typeByIdx.get(idx));

    // Skip softwareLoopback (IANA ifType 24)
    if (ifType === 24) {
      continue;
    }

    const name: string | undefined =
      varbindToString(xNameByIdx.get(idx)) ||
      varbindToString(descrByIdx.get(idx));

    if (!name || name === "lo" || name.startsWith("veth")) {
      continue;
    }

    const rx: number | undefined =
      varbindToNumber(hcInByIdx.get(idx)) ??
      varbindToNumber(in32ByIdx.get(idx));
    const tx: number | undefined =
      varbindToNumber(hcOutByIdx.get(idx)) ??
      varbindToNumber(out32ByIdx.get(idx));

    if (rx === undefined || tx === undefined) {
      continue;
    }

    networkInterfaces.push({
      device: name,
      receiveBytes: rx,
      transmitBytes: tx,
      startTimeMs,
    });
  }

  const snapshot: HostMetricsSnapshot = {
    hostIdentifier: params.hostIdentifier,
    collectedAtMs: params.collectedAtMs,
    protocol: HostCollectionProtocol.SNMP,
    osType: osInfo.osType,
    osDescription: sysDescr,
    arch: osInfo.arch,
    cpuCores,
    cpuUtilization,
    memory,
    swap,
    loadAverage,
    uptimeSeconds,
    filesystems: filesystems.length > 0 ? filesystems : undefined,
    networkInterfaces:
      networkInterfaces.length > 0 ? networkInterfaces : undefined,
    processCountsByStatus,
  };

  const summary: HostCollectionSummary = {
    osType: osInfo.osType,
    filesystemCount: filesystems.length,
  };

  if (sysName) {
    summary.hostname = sysName;
  }

  if (sysDescr) {
    summary.osDescription = sysDescr;
  }

  if (osInfo.arch) {
    summary.arch = osInfo.arch;
  }

  if (cpuCores !== undefined) {
    summary.cpuCores = cpuCores;
  }

  if (cpuUtilization) {
    summary.cpuPercent =
      Math.round((cpuUtilization.user + cpuUtilization.system) * 1000) / 10;
  }

  if (memory && memory.totalBytes > 0) {
    summary.totalMemoryBytes = memory.totalBytes;
    summary.memoryPercent =
      Math.round((memory.usedBytes / memory.totalBytes) * 1000) / 10;
  }

  return { snapshot, summary, rawCpuCounters };
}

async function safeWalk(
  client: SnmpHostClient,
  rootOid: string,
): Promise<Array<snmp.Varbind>> {
  try {
    return await client.walkSubtree(rootOid);
  } catch {
    return [];
  }
}

async function safeGetScalars(
  client: SnmpHostClient,
  oids: Array<string>,
): Promise<Map<string, snmp.Varbind>> {
  try {
    return await client.getScalars(oids);
  } catch {
    return new Map();
  }
}

export interface SnmpHostCollectorDependencies {
  createClient: (params: {
    address: string;
    port: number;
    credentials: HostCollectionCredentials;
  }) => SnmpHostClient;
}

const DEFAULT_SNMP_DEPS: SnmpHostCollectorDependencies = {
  createClient: createNetSnmpHostClient,
};

export default class SnmpHostCollector {
  public static async collect(
    job: HostCollectionJob,
    deps: SnmpHostCollectorDependencies = DEFAULT_SNMP_DEPS,
  ): Promise<HostCollectionReport> {
    const startedAtMs: number = Date.now();
    let client: SnmpHostClient | undefined = undefined;

    try {
      client = deps.createClient({
        address: job.address,
        port: job.port,
        credentials: job.credentials,
      });

      // Core SNMPv2 + HOST-RESOURCES scalars (must succeed to prove reachability & auth).
      const coreScalars: Map<string, snmp.Varbind> = await client.getScalars([
        OID_SYS_DESCR,
        OID_SYS_UPTIME,
        OID_SYS_NAME,
        OID_HR_SYSTEM_UPTIME,
        OID_HR_SYSTEM_PROCESSES,
      ]);

      // Optional UCD-SNMP scalars (Linux/BSD net-snmpd).
      const ucdScalars: Map<string, snmp.Varbind> = await safeGetScalars(
        client,
        [
          OID_UCD_MEM_TOTAL_SWAP,
          OID_UCD_MEM_AVAIL_SWAP,
          OID_UCD_MEM_TOTAL_REAL,
          OID_UCD_MEM_AVAIL_REAL,
          OID_UCD_MEM_BUFFER,
          OID_UCD_MEM_CACHED,
          OID_UCD_LOAD_1M,
          OID_UCD_LOAD_5M,
          OID_UCD_LOAD_15M,
          OID_UCD_CPU_RAW_USER,
          OID_UCD_CPU_RAW_NICE,
          OID_UCD_CPU_RAW_SYSTEM,
          OID_UCD_CPU_RAW_IDLE,
          OID_UCD_CPU_RAW_WAIT,
          OID_UCD_CPU_RAW_IRQ,
          OID_UCD_CPU_RAW_SOFTIRQ,
          OID_UCD_CPU_RAW_STEAL,
        ],
      );

      const mergedScalars: Map<string, snmp.Varbind> = new Map([
        ...coreScalars.entries(),
        ...ucdScalars.entries(),
      ]);

      const hrProcessorLoad: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_HR_PROCESSOR_LOAD,
      );
      const hrStorage: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_HR_STORAGE_TABLE,
      );
      const ifDescr: Array<snmp.Varbind> = await safeWalk(client, OID_IF_DESCR);
      const ifType: Array<snmp.Varbind> = await safeWalk(client, OID_IF_TYPE);
      const ifInOctets: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_IF_IN_OCTETS,
      );
      const ifOutOctets: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_IF_OUT_OCTETS,
      );
      const ifXName: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_IF_X_NAME,
      );
      const ifXHcInOctets: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_IF_X_HC_IN_OCTETS,
      );
      const ifXHcOutOctets: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_IF_X_HC_OUT_OCTETS,
      );

      const finishedAtMs: number = Date.now();
      const cached: SnmpHostCacheEntry | undefined = snmpHostCache.get(
        job.hostId,
      );
      const hasFreshPrevious: boolean =
        cached !== undefined &&
        finishedAtMs - cached.collectedAtMs <= MAX_DELTA_AGE_MS &&
        finishedAtMs >= cached.collectedAtMs;

      const builtData: {
        snapshot: HostMetricsSnapshot;
        summary: HostCollectionSummary;
        rawCpuCounters?: RawCpuCounters | undefined;
      } = buildSnmpHostSnapshot({
        raw: {
          scalars: mergedScalars,
          hrProcessorLoad,
          hrStorage,
          ifDescr,
          ifType,
          ifInOctets,
          ifOutOctets,
          ifXName,
          ifXHcInOctets,
          ifXHcOutOctets,
        },
        hostIdentifier: job.hostIdentifier,
        collectedAtMs: finishedAtMs,
        previousCpuCounters: hasFreshPrevious ? cached?.cpuCounters : undefined,
        counterStartTimeMs: cached?.counterStartTimeMs ?? finishedAtMs,
        options: job.options,
      });

      setSnmpCache(job.hostId, {
        collectedAtMs: finishedAtMs,
        cpuCounters: builtData.rawCpuCounters,
        counterStartTimeMs: cached?.counterStartTimeMs ?? finishedAtMs,
      });

      const otlp: HostOtlpBuildResult = HostOtlpMetricBuilder.build(
        builtData.snapshot,
      );

      if (otlp.datapointCount === 0) {
        return {
          hostId: job.hostId,
          settingsVersion: job.settingsVersion,
          succeeded: false,
          collectedAt: new Date(finishedAtMs).toISOString(),
          durationMs: Math.max(0, finishedAtMs - startedAtMs),
          errorCode: HostCollectionErrorCode.UnsupportedOs,
          errorMessage:
            "SNMP agent responded, but HOST-RESOURCES-MIB and UCD-SNMP-MIB returned no host metrics.",
          summary: builtData.summary,
        };
      }

      builtData.summary.resourceCount = otlp.resourceCount;
      builtData.summary.datapointCount = otlp.datapointCount;

      return {
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: true,
        collectedAt: new Date(finishedAtMs).toISOString(),
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        resourceMetrics: otlp.resourceMetrics,
        summary: builtData.summary,
      };
    } catch (err) {
      const finishedAtMs: number = Date.now();
      const classified: {
        errorCode: HostCollectionErrorCode;
        errorMessage: string;
      } = classifySnmpError(err);

      return {
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: false,
        collectedAt: new Date(finishedAtMs).toISOString(),
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        errorCode: classified.errorCode,
        errorMessage: classified.errorMessage,
      };
    } finally {
      client?.close();
    }
  }

  public static async test(
    job: HostConnectionTestJob,
    deps: SnmpHostCollectorDependencies = DEFAULT_SNMP_DEPS,
  ): Promise<HostConnectionTestReport> {
    const startedAtMs: number = Date.now();
    let client: SnmpHostClient | undefined = undefined;

    try {
      client = deps.createClient({
        address: job.address,
        port: job.port,
        credentials: job.credentials,
      });

      const scalars: Map<string, snmp.Varbind> = await client.getScalars([
        OID_SYS_DESCR,
        OID_SYS_UPTIME,
        OID_SYS_NAME,
        OID_HR_SYSTEM_UPTIME,
      ]);

      const hrProcessorLoad: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_HR_PROCESSOR_LOAD,
      );
      const hrStorage: Array<snmp.Varbind> = await safeWalk(
        client,
        OID_HR_STORAGE_TABLE,
      );

      const finishedAtMs: number = Date.now();
      const { summary } = buildSnmpHostSnapshot({
        raw: {
          scalars,
          hrProcessorLoad,
          hrStorage,
          ifDescr: [],
          ifType: [],
          ifInOctets: [],
          ifOutOctets: [],
          ifXName: [],
          ifXHcInOctets: [],
          ifXHcOutOctets: [],
        },
        hostIdentifier: job.address,
        collectedAtMs: finishedAtMs,
      });

      return {
        hostConnectionTestId: job.hostConnectionTestId,
        succeeded: true,
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        summary,
      };
    } catch (err) {
      const finishedAtMs: number = Date.now();
      const classified: {
        errorCode: HostCollectionErrorCode;
        errorMessage: string;
      } = classifySnmpError(err);

      return {
        hostConnectionTestId: job.hostConnectionTestId,
        succeeded: false,
        durationMs: Math.max(0, finishedAtMs - startedAtMs),
        errorCode: classified.errorCode,
        errorMessage: classified.errorMessage,
      };
    } finally {
      client?.close();
    }
  }
}
