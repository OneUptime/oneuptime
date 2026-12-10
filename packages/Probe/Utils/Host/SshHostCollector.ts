import HostOtlpMetricBuilder, {
  HostCpuUtilizationSnapshot,
  HostDiskSnapshot,
  HostFilesystemSnapshot,
  HostLoadAverageSnapshot,
  HostMemorySnapshot,
  HostMetricsSnapshot,
  HostNetworkInterfaceSnapshot,
  HostOtlpBuildResult,
  HostProcessSnapshot,
  HostSwapSnapshot,
  HostSystemdUnitSnapshot,
} from "./HostOtlpMetricBuilder";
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
  HostPresentedIdentity,
} from "Common/Types/HostCollection/HostProbeCollection";
import HostIdentityFingerprint from "Common/Utils/HostCollection/HostIdentityFingerprint";
import OldestKeyMap from "Common/Utils/OldestKeyMap";
import crypto from "crypto";
import { Client, ClientChannel, ConnectConfig } from "ssh2";

/*
 * Read-only Linux / POSIX SSH host collector (#13571).
 *
 * Security invariants:
 *   1. Strict TOFU SSH host-key verification: `hostVerifier` checks the server's
 *      raw host key SHA-256 against `trustedIdentityFingerprint` BEFORE any
 *      credentials are sent or commands run. Missing or mismatched keys fail
 *      with HostKeyUntrusted / HostKeyChanged and return the presented key
 *      fingerprint so the user can verify & trust it explicitly.
 *   2. Zero user input interpolated into remote commands: runs one hardcoded
 *      read-only inspection script reading /proc, df, uname, hostname, and
 *      optional bounded `ps` / `systemctl list-units`. Never runs sudo.
 *   3. Single auth attempt: authentication failures map directly to
 *      AuthenticationFailed so OneUptime halts polling immediately and never
 *      triggers fail2ban or PAM lockouts.
 *   4. Credentials stay strictly in memory and are never logged.
 */

const SSH_CONNECT_TIMEOUT_MS: number = 15_000;
const SSH_EXEC_TIMEOUT_MS: number = 25_000;
const SSH_MAX_STDOUT_BYTES: number = 4 * 1024 * 1024;
const MAX_CACHED_HOSTS: number = 2_000;
const MAX_DELTA_AGE_MS: number = 15 * 60 * 1000;
const DEFAULT_MAX_PROCESSES: number = 25;
const HARD_MAX_PROCESSES: number = 100;
const HARD_MAX_SYSTEMD_UNITS: number = 500;
const SECTOR_SIZE_BYTES: number = 512;

const WHITESPACE_SPLIT: RegExp = /\s+/;
const QUOTE_STRIP: RegExp = /^["']|["']$/g;
const DISK_PARTITION_SUFFIX: RegExp =
  /^(sd[a-z]+|vd[a-z]+|xvd[a-z]+|hd[a-z]+)[0-9]+$/;
const NVME_PARTITION_SUFFIX: RegExp = /^(nvme[0-9]+n[0-9]+)p[0-9]+$/;
const LOOP_OR_RAM_DISK: RegExp = /^(loop|ram|zram|dm-|sr)[0-9]/;
const SECTION_HEADER_PREFIX: string = "===ONEUPTIME_SECTION:";
const SECTION_HEADER_SUFFIX: string = "===";

const EXCLUDED_FS_TYPES: ReadonlySet<string> = new Set<string>([
  "autofs",
  "binfmt_misc",
  "bpf",
  "cgroup",
  "cgroup2",
  "configfs",
  "debugfs",
  "devfs",
  "devpts",
  "devtmpfs",
  "efivarfs",
  "erofs",
  "fuse.lxcfs",
  "fuse.portal",
  "fusectl",
  "hugetlbfs",
  "iso9660",
  "cd9660",
  "mqueue",
  "nsfs",
  "overlay",
  "proc",
  "pstore",
  "ramfs",
  "rpc_pipefs",
  "securityfs",
  "selinuxfs",
  "squashfs",
  "sysfs",
  "tmpfs",
  "tracefs",
]);

const EXCLUDED_MOUNT_PREFIXES: ReadonlyArray<string> = [
  "/snap/",
  "/proc/",
  "/sys/",
  "/dev/",
  "/run/docker/",
  "/var/lib/docker/overlay2/",
  "/var/lib/containerd/",
];

export interface RawCpuCounters {
  user: number;
  nice: number;
  system: number;
  idle: number;
  iowait: number;
  irq: number;
  softirq: number;
  steal: number;
}

interface HostSampleCacheEntry {
  collectedAtMs: number;
  cpuCounters?: RawCpuCounters | undefined;
  counterStartTimeMs: number;
}

// Bounded: the oldest host's sample is let go first (OldestKeyMap).
const hostSampleCache: OldestKeyMap<string, HostSampleCacheEntry> =
  new OldestKeyMap();

export function resetSshHostCollectorState(): void {
  hostSampleCache.clear();
}

function setSampleCache(hostId: string, entry: HostSampleCacheEntry): void {
  if (
    !hostSampleCache.has(hostId) &&
    hostSampleCache.size >= MAX_CACHED_HOSTS
  ) {
    const oldestKey: string | undefined = hostSampleCache.oldestKey();

    if (oldestKey !== undefined) {
      hostSampleCache.delete(oldestKey);
    }
  }

  hostSampleCache.set(hostId, entry);
}

export function extractSshHostKeyIdentity(
  keyBuffer: Buffer,
): HostPresentedIdentity {
  const digest: Buffer = crypto.createHash("sha256").update(keyBuffer).digest();
  const pairs: Array<string> = [];

  for (let i: number = 0; i < digest.length; i++) {
    pairs.push(digest[i]!.toString(16).toUpperCase().padStart(2, "0"));
  }

  const fingerprint256: string = pairs.join(":");
  const sshFingerprint: string | undefined =
    HostIdentityFingerprint.toSshDisplay(fingerprint256) || undefined;

  let keyType: string | undefined = undefined;

  if (keyBuffer.length >= 4) {
    const algLen: number = keyBuffer.readUInt32BE(0);

    if (algLen > 0 && algLen <= 128 && 4 + algLen <= keyBuffer.length) {
      const candidate: string = keyBuffer
        .subarray(4, 4 + algLen)
        .toString("ascii");

      if (candidate.length > 0 && !candidate.includes("\0")) {
        keyType = candidate;
      }
    }
  }

  const identity: HostPresentedIdentity = {
    kind: "ssh-host-key",
    fingerprint256,
  };

  if (sshFingerprint) {
    identity.sshFingerprint = sshFingerprint;
  }

  if (keyType) {
    identity.keyType = keyType;
  }

  return identity;
}

export function buildSshReadOnlyCommand(options?: {
  collectProcesses?: boolean | undefined;
  maxProcesses?: number | undefined;
  collectServices?: boolean | undefined;
  lightweightTest?: boolean | undefined;
}): string {
  const lines: Array<string> = [
    "LC_ALL=C",
    "echo '===ONEUPTIME_SECTION:UNAME==='",
    "uname -s 2>/dev/null || true",
    "uname -m 2>/dev/null || true",
    "uname -r 2>/dev/null || true",
    "echo '===ONEUPTIME_SECTION:HOSTNAME==='",
    "(hostname -f 2>/dev/null || hostname 2>/dev/null || true)",
    "echo '===ONEUPTIME_SECTION:IPS==='",
    "(hostname -I 2>/dev/null || true)",
    "echo '===ONEUPTIME_SECTION:OS_RELEASE==='",
    "cat /etc/os-release 2>/dev/null || true",
    "echo '===ONEUPTIME_SECTION:NPROC==='",
    "(nproc 2>/dev/null || grep -c '^processor' /proc/cpuinfo 2>/dev/null || true)",
    "echo '===ONEUPTIME_SECTION:PROC_STAT==='",
    "head -n 1 /proc/stat 2>/dev/null || true",
    "echo '===ONEUPTIME_SECTION:PROC_MEMINFO==='",
    "cat /proc/meminfo 2>/dev/null || true",
    "echo '===ONEUPTIME_SECTION:PROC_LOADAVG==='",
    "cat /proc/loadavg 2>/dev/null || true",
    "echo '===ONEUPTIME_SECTION:PROC_UPTIME==='",
    "cat /proc/uptime 2>/dev/null || true",
    "echo '===ONEUPTIME_SECTION:DF_BYTES==='",
    "df -PT -B1 2>/dev/null || df -P -k 2>/dev/null || true",
  ];

  if (!options?.lightweightTest) {
    lines.push(
      "echo '===ONEUPTIME_SECTION:DF_INODES==='",
      "df -PT -i 2>/dev/null || df -P -i 2>/dev/null || true",
      "echo '===ONEUPTIME_SECTION:PROC_NET_DEV==='",
      "cat /proc/net/dev 2>/dev/null || true",
      "echo '===ONEUPTIME_SECTION:PROC_DISKSTATS==='",
      "cat /proc/diskstats 2>/dev/null || true",
      "echo '===ONEUPTIME_SECTION:PROC_STATES==='",
      "ps -eo stat= 2>/dev/null || true",
    );

    if (options?.collectProcesses) {
      const limit: number = Math.min(
        HARD_MAX_PROCESSES,
        Math.max(1, Math.floor(options.maxProcesses ?? DEFAULT_MAX_PROCESSES)),
      );
      lines.push(
        "echo '===ONEUPTIME_SECTION:TOP_PROCESSES==='",
        `ps -eo pid=,user=,pcpu=,rss=,comm=,args= --sort=-pcpu 2>/dev/null | head -n ${limit} || true`,
      );
    }

    if (options?.collectServices !== false) {
      lines.push(
        "echo '===ONEUPTIME_SECTION:SYSTEMD_UNITS==='",
        `command -v systemctl >/dev/null 2>&1 && systemctl list-units --type=service --all --plain --no-legend --no-pager 2>/dev/null | head -n ${HARD_MAX_SYSTEMD_UNITS} || true`,
      );
    }
  }

  return lines.join("\n");
}

export function splitSections(stdout: string): Map<string, string> {
  const sections: Map<string, string> = new Map();
  let currentKey: string | null = null;
  let currentLines: Array<string> = [];

  for (const rawLine of stdout.split("\n")) {
    const trimmed: string = rawLine.replace(/\r$/, "");

    if (
      trimmed.startsWith(SECTION_HEADER_PREFIX) &&
      trimmed.endsWith(SECTION_HEADER_SUFFIX)
    ) {
      if (currentKey !== null) {
        sections.set(currentKey, currentLines.join("\n"));
      }

      currentKey = trimmed.slice(
        SECTION_HEADER_PREFIX.length,
        trimmed.length - SECTION_HEADER_SUFFIX.length,
      );
      currentLines = [];
      continue;
    }

    if (currentKey !== null) {
      currentLines.push(trimmed);
    }
  }

  if (currentKey !== null) {
    sections.set(currentKey, currentLines.join("\n"));
  }

  return sections;
}

export function parseProcStat(text: string): RawCpuCounters | null {
  for (const line of text.split("\n")) {
    const trimmed: string = line.trim();

    if (!trimmed.startsWith("cpu ")) {
      continue;
    }

    const parts: Array<string> = trimmed.split(WHITESPACE_SPLIT);

    if (parts.length < 5) {
      return null;
    }

    const num: (idx: number) => number = (idx: number): number => {
      const parsed: number = Number(parts[idx] ?? 0);
      return Number.isFinite(parsed) && parsed >= 0 ? parsed : 0;
    };

    return {
      user: num(1),
      nice: num(2),
      system: num(3),
      idle: num(4),
      iowait: num(5),
      irq: num(6),
      softirq: num(7),
      steal: num(8),
    };
  }

  return null;
}

export function computeCpuUtilizationFromCounters(
  current: RawCpuCounters,
  previous?: RawCpuCounters | undefined,
): HostCpuUtilizationSnapshot | undefined {
  let dUser: number = current.user;
  let dNice: number = current.nice;
  let dSystem: number = current.system;
  let dIdle: number = current.idle;
  let dIowait: number = current.iowait;
  let dIrq: number = current.irq;
  let dSoftirq: number = current.softirq;
  let dSteal: number = current.steal;

  if (previous) {
    const diffUser: number = current.user - previous.user;
    const diffNice: number = current.nice - previous.nice;
    const diffSystem: number = current.system - previous.system;
    const diffIdle: number = current.idle - previous.idle;
    const diffIowait: number = current.iowait - previous.iowait;
    const diffIrq: number = current.irq - previous.irq;
    const diffSoftirq: number = current.softirq - previous.softirq;
    const diffSteal: number = current.steal - previous.steal;

    const allNonNegative: boolean =
      diffUser >= 0 &&
      diffNice >= 0 &&
      diffSystem >= 0 &&
      diffIdle >= 0 &&
      diffIowait >= 0 &&
      diffIrq >= 0 &&
      diffSoftirq >= 0 &&
      diffSteal >= 0;

    const diffTotal: number =
      diffUser +
      diffNice +
      diffSystem +
      diffIdle +
      diffIowait +
      diffIrq +
      diffSoftirq +
      diffSteal;

    if (allNonNegative && diffTotal > 0) {
      dUser = diffUser;
      dNice = diffNice;
      dSystem = diffSystem;
      dIdle = diffIdle;
      dIowait = diffIowait;
      dIrq = diffIrq;
      dSoftirq = diffSoftirq;
      dSteal = diffSteal;
    }
  }

  const total: number =
    dUser + dNice + dSystem + dIdle + dIowait + dIrq + dSoftirq + dSteal;

  if (total <= 0) {
    return undefined;
  }

  return {
    user: (dUser + dNice) / total,
    system: (dSystem + dIrq + dSoftirq) / total,
    idle: dIdle / total,
    wait: dIowait / total,
    nice: dNice / total,
    steal: dSteal / total,
    interrupt: (dIrq + dSoftirq) / total,
  };
}

export function parseProcMeminfo(text: string): {
  memory?: HostMemorySnapshot | undefined;
  swap?: HostSwapSnapshot | undefined;
} {
  const kb: Map<string, number> = new Map();

  for (const line of text.split("\n")) {
    const colonIdx: number = line.indexOf(":");

    if (colonIdx <= 0) {
      continue;
    }

    const key: string = line.slice(0, colonIdx).trim();
    const rest: string = line.slice(colonIdx + 1).trim();
    const numToken: string = rest.split(WHITESPACE_SPLIT)[0] || "";
    const parsed: number = Number(numToken);

    if (Number.isFinite(parsed) && parsed >= 0) {
      kb.set(key, parsed);
    }
  }

  const totalKb: number | undefined = kb.get("MemTotal");
  let memory: HostMemorySnapshot | undefined = undefined;

  if (totalKb && totalKb > 0) {
    const freeKb: number = kb.get("MemFree") ?? 0;
    const buffersKb: number = kb.get("Buffers") ?? 0;
    const cachedKb: number = kb.get("Cached") ?? 0;
    const sReclaimableKb: number = kb.get("SReclaimable") ?? 0;
    const sUnreclaimKb: number = kb.get("SUnreclaim") ?? 0;

    /*
     * Match OTel hostmetrics Linux memory breakdown so the disjoint states
     * sum exactly to MemTotal (which Telemetry ingest sums to totalMemoryBytes)
     * and `state=used` excludes buffers, page cache, and reclaimable slab.
     */
    const nonUsedKb: number =
      freeKb + buffersKb + cachedKb + sReclaimableKb + sUnreclaimKb;
    const usedKb: number = Math.max(0, totalKb - nonUsedKb);

    memory = {
      totalBytes: totalKb * 1024,
      usedBytes: usedKb * 1024,
      freeBytes: freeKb * 1024,
      bufferedBytes: buffersKb * 1024,
      cachedBytes: cachedKb * 1024,
      slabReclaimableBytes: sReclaimableKb * 1024,
      slabUnreclaimableBytes: sUnreclaimKb * 1024,
    };
  }

  let swap: HostSwapSnapshot | undefined = undefined;
  const swapTotalKb: number = kb.get("SwapTotal") ?? 0;

  if (swapTotalKb > 0) {
    const swapFreeKb: number = Math.min(swapTotalKb, kb.get("SwapFree") ?? 0);
    const swapUsedKb: number = Math.max(0, swapTotalKb - swapFreeKb);

    swap = {
      usedBytes: swapUsedKb * 1024,
      freeBytes: swapFreeKb * 1024,
      device: "swap",
    };
  }

  return { memory, swap };
}

export function parseProcLoadavg(
  text: string,
): HostLoadAverageSnapshot | undefined {
  const trimmed: string = text.trim();

  if (!trimmed) {
    return undefined;
  }

  const parts: Array<string> = trimmed.split(WHITESPACE_SPLIT);
  const m1: number = Number(parts[0]);

  if (!Number.isFinite(m1) || m1 < 0) {
    return undefined;
  }

  const m5: number = Number(parts[1]);
  const m15: number = Number(parts[2]);

  const result: HostLoadAverageSnapshot = { m1 };

  if (Number.isFinite(m5) && m5 >= 0) {
    result.m5 = m5;
  }

  if (Number.isFinite(m15) && m15 >= 0) {
    result.m15 = m15;
  }

  return result;
}

export function parseProcUptime(text: string): number | undefined {
  const trimmed: string = text.trim();

  if (!trimmed) {
    return undefined;
  }

  const first: string = trimmed.split(WHITESPACE_SPLIT)[0] || "";
  const seconds: number = Number(first);

  return Number.isFinite(seconds) && seconds >= 0 ? seconds : undefined;
}

export function parseOsRelease(text: string): {
  osDescription?: string | undefined;
  osVersion?: string | undefined;
} {
  const fields: Map<string, string> = new Map();

  for (const line of text.split("\n")) {
    const trimmed: string = line.trim();

    if (!trimmed || trimmed.startsWith("#")) {
      continue;
    }

    const eqIdx: number = trimmed.indexOf("=");

    if (eqIdx <= 0) {
      continue;
    }

    const key: string = trimmed.slice(0, eqIdx).trim();
    const val: string = trimmed
      .slice(eqIdx + 1)
      .trim()
      .replace(QUOTE_STRIP, "");

    if (val) {
      fields.set(key, val);
    }
  }

  const pretty: string | undefined =
    fields.get("PRETTY_NAME") || fields.get("NAME");
  const version: string | undefined =
    fields.get("VERSION_ID") || fields.get("VERSION");

  return {
    osDescription: pretty,
    osVersion: version,
  };
}

export function parseDfBytes(text: string): Array<HostFilesystemSnapshot> {
  const lines: Array<string> = text
    .split("\n")
    .map((line: string): string => {
      return line.trim();
    })
    .filter((line: string): boolean => {
      return line.length > 0;
    });

  if (lines.length < 2) {
    return [];
  }

  const header: string = lines[0]!;
  const hasTypeColumn: boolean = header.includes("Type");
  const isKilobytes: boolean =
    header.includes("1024-blocks") || header.includes("1K-blocks");
  const multiplier: number = isKilobytes ? 1024 : 1;

  const filesystems: Array<HostFilesystemSnapshot> = [];

  for (let i: number = 1; i < lines.length; i++) {
    const parts: Array<string> = lines[i]!.split(WHITESPACE_SPLIT);
    const minCols: number = hasTypeColumn ? 7 : 6;

    if (parts.length < minCols) {
      continue;
    }

    const device: string = parts[0]!;
    const fsType: string | undefined = hasTypeColumn ? parts[1]! : undefined;
    const totalRaw: number = Number(parts[hasTypeColumn ? 2 : 1]);
    const usedRaw: number = Number(parts[hasTypeColumn ? 3 : 2]);
    const availRaw: number = Number(parts[hasTypeColumn ? 4 : 3]);
    const mountpoint: string = parts
      .slice(hasTypeColumn ? 6 : 5)
      .join(" ")
      .trim();

    if (
      !mountpoint ||
      !Number.isFinite(totalRaw) ||
      !Number.isFinite(usedRaw) ||
      !Number.isFinite(availRaw) ||
      totalRaw <= 0
    ) {
      continue;
    }

    const snapshot: HostFilesystemSnapshot = {
      mountpoint,
      device,
      totalBytes: totalRaw * multiplier,
      usedBytes: Math.max(0, usedRaw * multiplier),
      freeBytes: Math.max(0, availRaw * multiplier),
    };

    if (fsType) {
      snapshot.fsType = fsType;
    }

    filesystems.push(snapshot);
  }

  return filesystems;
}

export function parseDfInodes(
  text: string,
): Map<string, { used: number; free: number }> {
  const byMount: Map<string, { used: number; free: number }> = new Map();
  const lines: Array<string> = text
    .split("\n")
    .map((line: string): string => {
      return line.trim();
    })
    .filter((line: string): boolean => {
      return line.length > 0;
    });

  if (lines.length < 2) {
    return byMount;
  }

  const hasTypeColumn: boolean = lines[0]!.includes("Type");

  for (let i: number = 1; i < lines.length; i++) {
    const parts: Array<string> = lines[i]!.split(WHITESPACE_SPLIT);
    const minCols: number = hasTypeColumn ? 7 : 6;

    if (parts.length < minCols) {
      continue;
    }

    const used: number = Number(parts[hasTypeColumn ? 3 : 2]);
    const free: number = Number(parts[hasTypeColumn ? 4 : 3]);
    const mountpoint: string = parts
      .slice(hasTypeColumn ? 6 : 5)
      .join(" ")
      .trim();

    if (
      mountpoint &&
      Number.isFinite(used) &&
      Number.isFinite(free) &&
      used >= 0 &&
      free >= 0
    ) {
      byMount.set(mountpoint, { used, free });
    }
  }

  return byMount;
}

export function filterHostFilesystems(
  filesystems: Array<HostFilesystemSnapshot>,
  options?: HostCollectionOptions | undefined,
): Array<HostFilesystemSnapshot> {
  const includeSet: ReadonlySet<string> | null =
    options?.includeMountpoints && options.includeMountpoints.length > 0
      ? new Set(options.includeMountpoints)
      : null;
  const excludeSet: ReadonlySet<string> = new Set(
    options?.excludeMountpoints || [],
  );

  const seenMounts: Set<string> = new Set();
  const kept: Array<HostFilesystemSnapshot> = [];

  for (const fs of filesystems) {
    if (seenMounts.has(fs.mountpoint)) {
      continue;
    }

    if (excludeSet.has(fs.mountpoint)) {
      continue;
    }

    if (includeSet && !includeSet.has(fs.mountpoint)) {
      continue;
    }

    if (!includeSet) {
      if (fs.fsType && EXCLUDED_FS_TYPES.has(fs.fsType.toLowerCase())) {
        continue;
      }

      const isPseudoMount: boolean = EXCLUDED_MOUNT_PREFIXES.some(
        (prefix: string): boolean => {
          return fs.mountpoint.startsWith(prefix);
        },
      );

      if (isPseudoMount) {
        continue;
      }
    }

    seenMounts.add(fs.mountpoint);
    kept.push(fs);
  }

  return kept;
}

export function parseProcNetDev(
  text: string,
  startTimeMs: number,
): Array<HostNetworkInterfaceSnapshot> {
  const result: Array<HostNetworkInterfaceSnapshot> = [];

  for (const line of text.split("\n")) {
    const colonIdx: number = line.indexOf(":");

    if (colonIdx <= 0) {
      continue;
    }

    const device: string = line.slice(0, colonIdx).trim();

    if (!device || device === "lo" || device.startsWith("veth")) {
      continue;
    }

    const cols: Array<string> = line
      .slice(colonIdx + 1)
      .trim()
      .split(WHITESPACE_SPLIT);

    if (cols.length < 10) {
      continue;
    }

    const receiveBytes: number = Number(cols[0]);
    const transmitBytes: number = Number(cols[8]);

    if (
      Number.isFinite(receiveBytes) &&
      Number.isFinite(transmitBytes) &&
      receiveBytes >= 0 &&
      transmitBytes >= 0
    ) {
      result.push({
        device,
        receiveBytes,
        transmitBytes,
        startTimeMs,
      });
    }
  }

  return result;
}

export function parseProcDiskstats(
  text: string,
  startTimeMs: number,
): Array<HostDiskSnapshot> {
  const result: Array<HostDiskSnapshot> = [];

  for (const line of text.split("\n")) {
    const cols: Array<string> = line.trim().split(WHITESPACE_SPLIT);

    if (cols.length < 10) {
      continue;
    }

    const device: string = cols[2] || "";

    if (
      !device ||
      LOOP_OR_RAM_DISK.test(device) ||
      DISK_PARTITION_SUFFIX.test(device) ||
      NVME_PARTITION_SUFFIX.test(device)
    ) {
      continue;
    }

    const sectorsRead: number = Number(cols[5]);
    const sectorsWritten: number = Number(cols[9]);

    if (
      Number.isFinite(sectorsRead) &&
      Number.isFinite(sectorsWritten) &&
      sectorsRead >= 0 &&
      sectorsWritten >= 0
    ) {
      result.push({
        device,
        readBytes: sectorsRead * SECTOR_SIZE_BYTES,
        writeBytes: sectorsWritten * SECTOR_SIZE_BYTES,
        startTimeMs,
      });
    }
  }

  return result;
}

export function parseProcessStateCounts(
  text: string,
): Record<string, number> | undefined {
  const counts: Record<string, number> = {};
  let total: number = 0;

  for (const line of text.split("\n")) {
    const code: string = line.trim().charAt(0).toUpperCase();

    if (!code) {
      continue;
    }

    let status: string;

    switch (code) {
      case "R":
        status = "running";
        break;
      case "S":
        status = "sleeping";
        break;
      case "D":
        status = "blocked";
        break;
      case "I":
        status = "idle";
        break;
      case "Z":
        status = "zombie";
        break;
      case "T":
      case "t":
        status = "stopped";
        break;
      default:
        status = "unknown";
        break;
    }

    counts[status] = (counts[status] || 0) + 1;
    total += 1;
  }

  return total > 0 ? counts : undefined;
}

export function parseTopProcesses(
  text: string,
  cpuCores: number,
): Array<HostProcessSnapshot> {
  const processes: Array<HostProcessSnapshot> = [];
  const effectiveCores: number = Math.max(1, cpuCores);

  for (const line of text.split("\n")) {
    const trimmed: string = line.trim();

    if (!trimmed) {
      continue;
    }

    const parts: Array<string> = trimmed.split(WHITESPACE_SPLIT);

    if (parts.length < 5) {
      continue;
    }

    const pid: string = parts[0]!;
    const owner: string = parts[1]!;
    const pcpu: number = Number(parts[2]);
    const rssKb: number = Number(parts[3]);
    const executableName: string = parts[4]!;
    const command: string = parts.slice(5).join(" ").slice(0, 512);

    if (!pid || !executableName) {
      continue;
    }

    const entry: HostProcessSnapshot = {
      pid,
      executableName,
    };

    if (owner) {
      entry.owner = owner;
    }

    if (command) {
      entry.command = command;
    }

    if (Number.isFinite(pcpu) && pcpu >= 0) {
      // `ps` reports %CPU of a single core (0..100*cores); normalize to [0, 1] across all cores.
      entry.cpuUtilization = Math.min(1, pcpu / (100 * effectiveCores));
    }

    if (Number.isFinite(rssKb) && rssKb >= 0) {
      entry.memoryRssBytes = Math.round(rssKb * 1024);
    }

    processes.push(entry);
  }

  return processes;
}

export function parseSystemdUnits(
  text: string,
): Array<HostSystemdUnitSnapshot> {
  const units: Array<HostSystemdUnitSnapshot> = [];

  for (const line of text.split("\n")) {
    const trimmed: string = line.trim();

    if (!trimmed) {
      continue;
    }

    const parts: Array<string> = trimmed.split(WHITESPACE_SPLIT);

    if (parts.length < 4) {
      continue;
    }

    const name: string = parts[0]!;
    const activeState: string = parts[2]!.toLowerCase();

    if (!name.endsWith(".service")) {
      continue;
    }

    units.push({ name, activeState });
  }

  return units;
}

export interface ParsedSshHostTelemetry {
  snapshot: HostMetricsSnapshot;
  summary: HostCollectionSummary;
  rawCpuCounters?: RawCpuCounters | undefined;
}

export function parseSshProbeOutput(data: {
  stdout: string;
  hostIdentifier: string;
  collectedAtMs: number;
  previousCpuCounters?: RawCpuCounters | undefined;
  counterStartTimeMs?: number | undefined;
  options?: HostCollectionOptions | undefined;
}): ParsedSshHostTelemetry {
  const sections: Map<string, string> = splitSections(data.stdout);
  const startTimeMs: number = data.counterStartTimeMs ?? data.collectedAtMs;

  const unameLines: Array<string> = (sections.get("UNAME") || "")
    .split("\n")
    .map((l: string): string => {
      return l.trim();
    })
    .filter((l: string): boolean => {
      return l.length > 0;
    });

  const osType: string = (unameLines[0] || "linux").toLowerCase();
  const arch: string | undefined = unameLines[1] || undefined;
  const kernelRelease: string | undefined = unameLines[2] || undefined;

  const hostname: string | undefined =
    (sections.get("HOSTNAME") || "").trim().split("\n")[0]?.trim() || undefined;

  const ipAddresses: Array<string> = (sections.get("IPS") || "")
    .trim()
    .split(WHITESPACE_SPLIT)
    .filter((ip: string): boolean => {
      return ip.length > 0 && ip !== "127.0.0.1" && ip !== "::1";
    });

  const osRelease: {
    osDescription?: string | undefined;
    osVersion?: string | undefined;
  } = parseOsRelease(sections.get("OS_RELEASE") || "");
  const nprocRaw: number = Number((sections.get("NPROC") || "").trim());
  const cpuCores: number | undefined =
    Number.isFinite(nprocRaw) && nprocRaw > 0
      ? Math.round(nprocRaw)
      : undefined;

  const rawCpuCounters: RawCpuCounters | null = parseProcStat(
    sections.get("PROC_STAT") || "",
  );
  const cpuUtilization: HostCpuUtilizationSnapshot | undefined = rawCpuCounters
    ? computeCpuUtilizationFromCounters(
        rawCpuCounters,
        data.previousCpuCounters,
      )
    : undefined;

  const { memory, swap } = parseProcMeminfo(sections.get("PROC_MEMINFO") || "");
  const loadAverage: HostLoadAverageSnapshot | undefined = parseProcLoadavg(
    sections.get("PROC_LOADAVG") || "",
  );
  const uptimeSeconds: number | undefined = parseProcUptime(
    sections.get("PROC_UPTIME") || "",
  );

  const rawFilesystems: Array<HostFilesystemSnapshot> = parseDfBytes(
    sections.get("DF_BYTES") || "",
  );
  const inodesByMount: Map<string, { used: number; free: number }> =
    parseDfInodes(sections.get("DF_INODES") || "");

  for (const fs of rawFilesystems) {
    const inodes: { used: number; free: number } | undefined =
      inodesByMount.get(fs.mountpoint);

    if (inodes) {
      fs.inodesUsed = inodes.used;
      fs.inodesFree = inodes.free;
    }
  }

  const filesystems: Array<HostFilesystemSnapshot> = filterHostFilesystems(
    rawFilesystems,
    data.options,
  );

  const networkInterfaces: Array<HostNetworkInterfaceSnapshot> =
    parseProcNetDev(sections.get("PROC_NET_DEV") || "", startTimeMs);
  const disks: Array<HostDiskSnapshot> = parseProcDiskstats(
    sections.get("PROC_DISKSTATS") || "",
    startTimeMs,
  );
  const processCountsByStatus: Record<string, number> | undefined =
    parseProcessStateCounts(sections.get("PROC_STATES") || "");
  const processes: Array<HostProcessSnapshot> = parseTopProcesses(
    sections.get("TOP_PROCESSES") || "",
    cpuCores || 1,
  );
  const systemdUnits: Array<HostSystemdUnitSnapshot> = parseSystemdUnits(
    sections.get("SYSTEMD_UNITS") || "",
  );

  const snapshot: HostMetricsSnapshot = {
    hostIdentifier: data.hostIdentifier,
    collectedAtMs: data.collectedAtMs,
    protocol: HostCollectionProtocol.SSH,
    osType,
    osDescription: osRelease.osDescription,
    osVersion: osRelease.osVersion || kernelRelease,
    arch,
    ipAddresses: ipAddresses.length > 0 ? ipAddresses : undefined,
    cpuCores,
    cpuUtilization,
    memory,
    swap,
    loadAverage,
    uptimeSeconds,
    filesystems: filesystems.length > 0 ? filesystems : undefined,
    networkInterfaces:
      networkInterfaces.length > 0 ? networkInterfaces : undefined,
    disks: disks.length > 0 ? disks : undefined,
    processCountsByStatus,
    processes: processes.length > 0 ? processes : undefined,
    systemdUnits: systemdUnits.length > 0 ? systemdUnits : undefined,
  };

  const summary: HostCollectionSummary = {
    osType,
    filesystemCount: filesystems.length,
    serviceCount: systemdUnits.length,
  };

  if (hostname) {
    summary.hostname = hostname;
  }

  if (osRelease.osDescription) {
    summary.osDescription = osRelease.osDescription;
  }

  if (osRelease.osVersion || kernelRelease) {
    summary.osVersion = osRelease.osVersion || kernelRelease;
  }

  if (arch) {
    summary.arch = arch;
  }

  if (ipAddresses.length > 0) {
    summary.ipAddresses = ipAddresses;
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

  return {
    snapshot,
    summary,
    rawCpuCounters: rawCpuCounters || undefined,
  };
}

interface SshExecResult {
  succeeded: boolean;
  stdout?: string | undefined;
  errorCode?: HostCollectionErrorCode | undefined;
  errorMessage?: string | undefined;
  presentedIdentity?: HostPresentedIdentity | undefined;
}

function classifySshError(
  err: Error & { level?: string | undefined; code?: string | undefined },
): {
  errorCode: HostCollectionErrorCode;
  errorMessage: string;
} {
  const message: string = err.message || "SSH connection failed";
  const lower: string = message.toLowerCase();
  const code: string = (err.code || "").toUpperCase();

  if (
    err.level === "client-authentication" ||
    lower.includes("authentication") ||
    lower.includes("cannot parse privatekey") ||
    lower.includes("passphrase") ||
    lower.includes("unsupported key format")
  ) {
    return {
      errorCode: HostCollectionErrorCode.AuthenticationFailed,
      errorMessage:
        "SSH authentication was rejected by the host. Check the username, SSH key, or password and click Try again.",
    };
  }

  if (
    code === "ETIMEDOUT" ||
    err.level === "client-timeout" ||
    lower.includes("timed out") ||
    lower.includes("timeout")
  ) {
    return {
      errorCode: HostCollectionErrorCode.Timeout,
      errorMessage: `SSH connection timed out: ${message}`,
    };
  }

  if (
    code === "ECONNREFUSED" ||
    code === "EHOSTUNREACH" ||
    code === "ENETUNREACH" ||
    code === "ENOTFOUND" ||
    code === "EAI_AGAIN" ||
    code === "ECONNRESET"
  ) {
    return {
      errorCode: HostCollectionErrorCode.Unreachable,
      errorMessage: `Could not reach SSH host (${code}): ${message}`,
    };
  }

  return {
    errorCode: HostCollectionErrorCode.ProtocolError,
    errorMessage: message,
  };
}

function executeSshCommand(params: {
  address: string;
  port: number;
  credentials: HostCollectionCredentials;
  trustedIdentityFingerprint?: string | undefined;
  command: string;
}): Promise<SshExecResult> {
  return new Promise<SshExecResult>(
    (resolve: (value: SshExecResult) => void) => {
      let settled: boolean = false;
      let hostKeyErrorCode: HostCollectionErrorCode | undefined = undefined;
      let hostKeyIdentity: HostPresentedIdentity | undefined = undefined;

      const client: Client = new Client();
      let execTimer: ReturnType<typeof setTimeout> | undefined = undefined;

      const finish: (result: SshExecResult) => void = (
        result: SshExecResult,
      ): void => {
        if (settled) {
          return;
        }

        settled = true;

        if (execTimer) {
          clearTimeout(execTimer);
        }

        try {
          client.end();
          client.destroy();
        } catch {
          // Ignore cleanup errors.
        }

        resolve(result);
      };

      const connectConfig: ConnectConfig = {
        host: params.address,
        port: params.port,
        username: params.credentials.username || "",
        readyTimeout: SSH_CONNECT_TIMEOUT_MS,
        tryKeyboard: false,
        hostVerifier: (key: Buffer): boolean => {
          const identity: HostPresentedIdentity =
            extractSshHostKeyIdentity(key);
          hostKeyIdentity = identity;

          if (!params.trustedIdentityFingerprint) {
            hostKeyErrorCode = HostCollectionErrorCode.HostKeyUntrusted;
            return false;
          }

          if (
            !HostIdentityFingerprint.areEqual(
              params.trustedIdentityFingerprint,
              identity.fingerprint256,
            )
          ) {
            hostKeyErrorCode = HostCollectionErrorCode.HostKeyChanged;
            return false;
          }

          return true;
        },
      };

      if (params.credentials.authMethod === HostCredentialAuthMethod.SshKey) {
        if (!params.credentials.sshPrivateKey) {
          finish({
            succeeded: false,
            errorCode: HostCollectionErrorCode.AuthenticationFailed,
            errorMessage: "No SSH private key is configured for this host.",
          });
          return;
        }

        connectConfig.privateKey = params.credentials.sshPrivateKey;

        if (params.credentials.sshPassphrase) {
          connectConfig.passphrase = params.credentials.sshPassphrase;
        }
      } else if (
        params.credentials.authMethod === HostCredentialAuthMethod.SshPassword
      ) {
        if (!params.credentials.password) {
          finish({
            succeeded: false,
            errorCode: HostCollectionErrorCode.AuthenticationFailed,
            errorMessage: "No SSH password is configured for this host.",
          });
          return;
        }

        connectConfig.password = params.credentials.password;
      } else {
        finish({
          succeeded: false,
          errorCode: HostCollectionErrorCode.AuthenticationFailed,
          errorMessage: `Unsupported SSH auth method: ${params.credentials.authMethod}.`,
        });
        return;
      }

      client.on(
        "error",
        (
          err: Error & {
            level?: string | undefined;
            code?: string | undefined;
          },
        ) => {
          if (hostKeyErrorCode && hostKeyIdentity) {
            const displayFp: string =
              hostKeyIdentity.sshFingerprint || hostKeyIdentity.fingerprint256;
            const message: string =
              hostKeyErrorCode === HostCollectionErrorCode.HostKeyUntrusted
                ? `This host's SSH key (${displayFp}) is not yet trusted. Verify the fingerprint on the host and trust it to start collection.`
                : `This host presented a different SSH key (${displayFp}) than the pinned fingerprint. Confirm the host was rebuilt or rekeyed before trusting the new key.`;

            finish({
              succeeded: false,
              errorCode: hostKeyErrorCode,
              errorMessage: message,
              presentedIdentity: hostKeyIdentity,
            });
            return;
          }

          const classified: {
            errorCode: HostCollectionErrorCode;
            errorMessage: string;
          } = classifySshError(err);
          finish({
            succeeded: false,
            errorCode: classified.errorCode,
            errorMessage: classified.errorMessage,
          });
        },
      );

      client.on("ready", () => {
        execTimer = setTimeout(() => {
          finish({
            succeeded: false,
            errorCode: HostCollectionErrorCode.Timeout,
            errorMessage: `SSH telemetry command did not complete within ${SSH_EXEC_TIMEOUT_MS}ms.`,
          });
        }, SSH_EXEC_TIMEOUT_MS);

        client.exec(
          params.command,
          (err: Error | undefined, stream: ClientChannel) => {
            if (err) {
              finish({
                succeeded: false,
                errorCode: HostCollectionErrorCode.PermissionDenied,
                errorMessage: `Could not execute read-only SSH inspection command: ${err.message}`,
              });
              return;
            }

            const chunks: Array<Buffer> = [];
            let totalBytes: number = 0;

            stream.on("data", (chunk: Buffer) => {
              if (totalBytes + chunk.length <= SSH_MAX_STDOUT_BYTES) {
                chunks.push(chunk);
                totalBytes += chunk.length;
              }
            });

            stream.stderr.on("data", () => {
              // Drain stderr so the channel never blocks on backpressure.
            });

            stream.on("close", () => {
              finish({
                succeeded: true,
                stdout: Buffer.concat(chunks).toString("utf8"),
              });
            });
          },
        );
      });

      try {
        client.connect(connectConfig);
      } catch (err) {
        const classified: {
          errorCode: HostCollectionErrorCode;
          errorMessage: string;
        } = classifySshError(
          err instanceof Error ? err : new Error(String(err)),
        );
        finish({
          succeeded: false,
          errorCode: classified.errorCode,
          errorMessage: classified.errorMessage,
        });
      }
    },
  );
}

export default class SshHostCollector {
  public static async collect(
    job: HostCollectionJob,
  ): Promise<HostCollectionReport> {
    const startedAtMs: number = Date.now();
    const command: string = buildSshReadOnlyCommand({
      collectProcesses: job.options?.collectProcesses,
      maxProcesses: job.options?.maxProcesses,
      collectServices: job.options?.collectServices,
      lightweightTest: false,
    });

    const execResult: SshExecResult = await executeSshCommand({
      address: job.address,
      port: job.port,
      credentials: job.credentials,
      trustedIdentityFingerprint: job.trustedIdentityFingerprint,
      command,
    });

    const finishedAtMs: number = Date.now();
    const durationMs: number = Math.max(0, finishedAtMs - startedAtMs);

    if (!execResult.succeeded) {
      const failedReport: HostCollectionReport = {
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: false,
        collectedAt: new Date(finishedAtMs).toISOString(),
        durationMs,
        errorCode: execResult.errorCode || HostCollectionErrorCode.Unknown,
        errorMessage: execResult.errorMessage || "SSH host collection failed.",
      };

      if (execResult.presentedIdentity) {
        failedReport.presentedIdentity = execResult.presentedIdentity;
      }

      return failedReport;
    }

    const cached: HostSampleCacheEntry | undefined = hostSampleCache.get(
      job.hostId,
    );
    const hasFreshPrevious: boolean =
      cached !== undefined &&
      finishedAtMs - cached.collectedAtMs <= MAX_DELTA_AGE_MS &&
      finishedAtMs >= cached.collectedAtMs;

    const parsed: ParsedSshHostTelemetry = parseSshProbeOutput({
      stdout: execResult.stdout || "",
      hostIdentifier: job.hostIdentifier,
      collectedAtMs: finishedAtMs,
      previousCpuCounters: hasFreshPrevious ? cached?.cpuCounters : undefined,
      counterStartTimeMs: cached?.counterStartTimeMs ?? finishedAtMs,
      options: job.options,
    });

    setSampleCache(job.hostId, {
      collectedAtMs: finishedAtMs,
      cpuCounters: parsed.rawCpuCounters,
      counterStartTimeMs: cached?.counterStartTimeMs ?? finishedAtMs,
    });

    const built: HostOtlpBuildResult = HostOtlpMetricBuilder.build(
      parsed.snapshot,
    );

    if (built.datapointCount === 0) {
      return {
        hostId: job.hostId,
        settingsVersion: job.settingsVersion,
        succeeded: false,
        collectedAt: new Date(finishedAtMs).toISOString(),
        durationMs,
        errorCode: HostCollectionErrorCode.UnsupportedOs,
        errorMessage:
          "Connected over SSH, but no Linux /proc or filesystem metrics could be read from this host.",
        summary: parsed.summary,
      };
    }

    parsed.summary.resourceCount = built.resourceCount;
    parsed.summary.datapointCount = built.datapointCount;

    return {
      hostId: job.hostId,
      settingsVersion: job.settingsVersion,
      succeeded: true,
      collectedAt: new Date(finishedAtMs).toISOString(),
      durationMs,
      resourceMetrics: built.resourceMetrics,
      summary: parsed.summary,
    };
  }

  public static async test(
    job: HostConnectionTestJob,
  ): Promise<HostConnectionTestReport> {
    const startedAtMs: number = Date.now();
    const command: string = buildSshReadOnlyCommand({
      lightweightTest: true,
    });

    const execResult: SshExecResult = await executeSshCommand({
      address: job.address,
      port: job.port,
      credentials: job.credentials,
      trustedIdentityFingerprint: job.trustedIdentityFingerprint,
      command,
    });

    const finishedAtMs: number = Date.now();
    const durationMs: number = Math.max(0, finishedAtMs - startedAtMs);

    if (!execResult.succeeded) {
      const failedReport: HostConnectionTestReport = {
        hostConnectionTestId: job.hostConnectionTestId,
        succeeded: false,
        durationMs,
        errorCode: execResult.errorCode || HostCollectionErrorCode.Unknown,
        errorMessage: execResult.errorMessage || "SSH connection test failed.",
      };

      if (execResult.presentedIdentity) {
        failedReport.presentedIdentity = execResult.presentedIdentity;
      }

      return failedReport;
    }

    const parsed: ParsedSshHostTelemetry = parseSshProbeOutput({
      stdout: execResult.stdout || "",
      hostIdentifier: job.address,
      collectedAtMs: finishedAtMs,
    });

    return {
      hostConnectionTestId: job.hostConnectionTestId,
      succeeded: true,
      durationMs,
      summary: parsed.summary,
    };
  }
}
