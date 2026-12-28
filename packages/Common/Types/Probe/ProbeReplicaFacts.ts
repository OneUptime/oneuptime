import {
  ProbeReplicaDiagnostics,
  ProbeReplicaIssue,
  ProbeReplicaIssueKind,
} from "./ProbeReplicaDiagnostics";
import ProbeReportedVersionUtil from "./ProbeReportedVersion";

/*
 * WHAT ONE REPLICA OF A PROBE REPORTED, AS HEALTH > GLOBAL PROBES SHOWS IT
 * (#12956).
 *
 * Every replica of a probe reports how it runs with each /alive
 * (ProbeReplicaDiagnostics, kept for 5 minutes), and OneUptime Health
 * turns that into findings: results dropped, synthetic checks or device
 * polls waiting, stalls, ping or the browser not working. The findings
 * send the master admin to Health > Global Probes, which showed none of
 * it. Its Probe replicas card (#12791, ProbeReplicaRow.facts) now says,
 * under each replica's row (which gives its release and last report), what
 * it reported: since when it runs, how many checks, synthetic checks and
 * device polls it runs at once of how many it may, the results it holds
 * and dropped, its longest stall, its memory, and whether it can ping and
 * run a browser - with the trouble OneUptime Health finds in each (issues,
 * from evaluateProbeReplicaDiagnostics), so the page marks the number a
 * finding is about.
 *
 * Pure, with no Node or browser APIs.
 */

export enum ProbeReplicaPing {
  // It pings with ICMP, as a Ping monitor asks.
  Native = "native",
  // It cannot, so it checks Ping monitors over TCP port 80 instead.
  Fallback = "fallback",
  // It cannot ping.
  Unavailable = "unavailable",
}

export interface ProbeReplicaFacts {
  instanceId: string;
  hostname: string;
  // Its release, as the Version column says it; null when it says none.
  version: string | null;
  // When it last reported, and when it started, as ISO times; null when not known.
  reportedAt: string | null;
  startedAt: string | null;
  // PROBE_MONITORING_WORKERS and PROBE_MONITOR_FETCH_LIMIT, as it runs with them.
  monitoringWorkers: number;
  monitorFetchLimit: number;
  monitorSlotsUsed: number;
  monitorSlotsTotal: number;
  syntheticSlotsUsed: number;
  syntheticSlotsTotal: number;
  // Synthetic checks waiting for a browser, and the ones it refused since it started.
  syntheticWaiting: number;
  syntheticRefused: number;
  devicePollSlotsUsed: number;
  devicePollSlotsTotal: number;
  // Results it holds to send to OneUptime, and the ones it dropped since it started.
  resultsQueued: number;
  resultsDropped: number;
  // The longest its event loop stalled, lately.
  longestStallMs: number;
  rssBytes: number;
  heapUsedBytes: number;
  ping: ProbeReplicaPing;
  pingError: string | null;
  browserReady: boolean;
  browserError: string | null;
  // Free space in /dev/shm, which Chromium uses; null when it does not say.
  devShmFreeBytes: number | null;
  // What OneUptime Health finds wrong with it, in the order it was found.
  issues: Array<ProbeReplicaIssueKind>;
}

const ISSUE_KINDS: ReadonlyArray<string> = Object.values(ProbeReplicaIssueKind);
const PINGS: ReadonlyArray<string> = Object.values(ProbeReplicaPing);

// A count, never below 0; 0 for what is not one.
const readCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : 0;
};

// Bytes, or null for what is not a number of them.
const readBytes: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : null;
};

const readText: (value: unknown, max?: number) => string | null = (
  value: unknown,
  max: number = 500,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, max) : null;
};

// An ISO time, or null for what is not one.
const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  const text: string | null = readText(value, 64);

  return text && Number.isFinite(Date.parse(text)) ? text : null;
};

const isRecord: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

export default class ProbeReplicaFactsUtil {
  /*
   * What a replica reported, with the trouble OneUptime Health found in it:
   * the issues of its probe's evaluation that name it.
   */
  public static getFacts(
    replica: ProbeReplicaDiagnostics,
    issues: ReadonlyArray<ProbeReplicaIssue>,
  ): ProbeReplicaFacts {
    const kinds: Array<ProbeReplicaIssueKind> = [];

    for (const issue of issues) {
      if (
        issue.instanceId === replica.instanceId &&
        !kinds.includes(issue.kind)
      ) {
        kinds.push(issue.kind);
      }
    }

    const reportedAt: string | null = readTime(replica.reportedAt);
    const startedAt: string | null = reportedAt
      ? new Date(
          Date.parse(reportedAt) - readCount(replica.uptimeSeconds) * 1000,
        ).toISOString()
      : null;

    return {
      instanceId: replica.instanceId,
      hostname: replica.hostname,
      version:
        ProbeReportedVersionUtil.getRelease(replica.reportedVersion) ||
        readText(replica.reportedVersion, 100),
      reportedAt: reportedAt,
      startedAt: startedAt,
      monitoringWorkers: readCount(replica.monitoringWorkers),
      monitorFetchLimit: readCount(replica.monitorFetchLimit),
      monitorSlotsUsed: readCount(replica.monitorSlotsUsed),
      monitorSlotsTotal: readCount(replica.monitorSlotsTotal),
      syntheticSlotsUsed: readCount(replica.syntheticSlotsUsed),
      syntheticSlotsTotal: readCount(replica.syntheticSlotsTotal),
      syntheticWaiting: readCount(replica.syntheticWaiterCount),
      syntheticRefused: readCount(replica.syntheticRejectedCount),
      devicePollSlotsUsed: readCount(replica.devicePollSlotsUsed),
      devicePollSlotsTotal: readCount(replica.devicePollSlotsTotal),
      resultsQueued:
        readCount(replica.monitorBatcherQueueSize) +
        readCount(replica.deviceBatcherQueueSize),
      resultsDropped:
        readCount(replica.monitorBatcherDroppedCount) +
        readCount(replica.deviceBatcherDroppedCount),
      longestStallMs: readCount(replica.eventLoopMaxDriftMs),
      rssBytes: readCount(replica.rssBytes),
      heapUsedBytes: readCount(replica.heapUsedBytes),
      ping: replica.icmpFallbackActive
        ? ProbeReplicaPing.Fallback
        : !replica.icmpCapable || replica.icmpError
          ? ProbeReplicaPing.Unavailable
          : ProbeReplicaPing.Native,
      pingError: readText(replica.icmpError),
      browserReady: replica.playwrightReady && !replica.playwrightError,
      browserError: readText(replica.playwrightError),
      devShmFreeBytes: readBytes(replica.devShmFreeBytes),
      issues: kinds,
    };
  }

  // A replica's facts as JSON brought them; null for what is not a replica's.
  public static readFacts(value: unknown): ProbeReplicaFacts | null {
    if (!isRecord(value)) {
      return null;
    }

    const instanceId: string | null = readText(value["instanceId"], 255);

    if (!instanceId) {
      return null;
    }

    const ping: string | null = readText(value["ping"], 32);
    const issues: unknown = value["issues"];

    return {
      instanceId: instanceId,
      hostname: readText(value["hostname"], 255) || instanceId,
      version: readText(value["version"], 100),
      reportedAt: readTime(value["reportedAt"]),
      startedAt: readTime(value["startedAt"]),
      monitoringWorkers: readCount(value["monitoringWorkers"]),
      monitorFetchLimit: readCount(value["monitorFetchLimit"]),
      monitorSlotsUsed: readCount(value["monitorSlotsUsed"]),
      monitorSlotsTotal: readCount(value["monitorSlotsTotal"]),
      syntheticSlotsUsed: readCount(value["syntheticSlotsUsed"]),
      syntheticSlotsTotal: readCount(value["syntheticSlotsTotal"]),
      syntheticWaiting: readCount(value["syntheticWaiting"]),
      syntheticRefused: readCount(value["syntheticRefused"]),
      devicePollSlotsUsed: readCount(value["devicePollSlotsUsed"]),
      devicePollSlotsTotal: readCount(value["devicePollSlotsTotal"]),
      resultsQueued: readCount(value["resultsQueued"]),
      resultsDropped: readCount(value["resultsDropped"]),
      longestStallMs: readCount(value["longestStallMs"]),
      rssBytes: readCount(value["rssBytes"]),
      heapUsedBytes: readCount(value["heapUsedBytes"]),
      ping:
        ping && PINGS.includes(ping)
          ? (ping as ProbeReplicaPing)
          : ProbeReplicaPing.Native,
      pingError: readText(value["pingError"]),
      browserReady: value["browserReady"] !== false,
      browserError: readText(value["browserError"]),
      devShmFreeBytes: readBytes(value["devShmFreeBytes"]),
      issues: Array.isArray(issues)
        ? issues.filter((kind: unknown): kind is ProbeReplicaIssueKind => {
            return typeof kind === "string" && ISSUE_KINDS.includes(kind);
          })
        : [],
    };
  }
}
