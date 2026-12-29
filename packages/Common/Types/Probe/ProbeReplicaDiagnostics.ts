/*
 * Compact per-replica self-diagnostics reported by each Probe process on
 * POST /alive (#12026). Stored ephemerally in Valkey (zero Postgres schema
 * changes) so Admin Health Doctor (#12025) and Support Bundle can surface
 * per-replica misconfiguration, missing CAP_NET_RAW / ICMP fallback,
 * Playwright / /dev/shm issues, slot saturation, batcher drops, and
 * event-loop stalls.
 */

import ProbeClockSkewUtil from "./ProbeClockSkew";
import { ProbeDisagreement } from "./ProbeDisagreement";
import ProbeEgressUtil, { ProbeEgress } from "./ProbeEgress";
import {
  ProbeHelmDeployment,
  isSameProbeHelmDeployment,
  readProbeHelmDeployment,
} from "./ProbeDeployment";

export const PROBE_REPLICA_DIAGNOSTICS_FIELD: string = "diagnostics";

export const PROBE_REPLICA_DIAGNOSTICS_TTL_SECONDS: number = 5 * 60;
export const PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE: number = 200;

export const PROBE_REPLICA_DIAGNOSTICS_HIGH_EVENT_LOOP_DRIFT_MS: number = 2000;
export const PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES: number =
  128 * 1024 * 1024;

export const MAX_REPLICA_DIAGNOSTICS_ID_LENGTH: number = 128;
export const MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH: number = 255;
export const MAX_REPLICA_DIAGNOSTICS_VERSION_LENGTH: number = 100;
export const MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH: number = 500;

/*
 * Whose settings a probe that Docker Compose runs is set by (#11880): the
 * prefix of its settings in config.env - GLOBAL_PROBE_1 for probe-1,
 * GLOBAL_PROBE_2 for probe-2 - which docker-compose.base.yml hands it as
 * PROBE_CONFIG_ENV_PREFIX. OneUptime Health's fix for a probe that is
 * behind names that probe's own setting, such as
 * GLOBAL_PROBE_2_NETWORK_DEVICE_POLL_CONCURRENCY, rather than probe-1's.
 * Nothing but this shape is read, so what a probe reports can never make
 * the fix say anything else.
 */
export const PROBE_CONFIG_ENV_PREFIX_PATTERN: RegExp =
  /^GLOBAL_PROBE_[1-9][0-9]{0,2}$/;

export function readProbeConfigEnvPrefix(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  return PROBE_CONFIG_ENV_PREFIX_PATTERN.test(trimmed) ? trimmed : null;
}

/*
 * Classic monitor batching is inverted when a probe spawns many concurrent
 * fetch workers that each claim tiny batches (#11924): for the same total
 * concurrency (workers * fetchLimit), it multiplies HTTP /monitor/list
 * requests and Postgres claim queries/lock contention.
 */
export const INVERTED_BATCHING_MIN_WORKERS: number = 10;
export const INVERTED_BATCHING_MAX_FETCH_LIMIT: number = 10;

export function isInvertedMonitorBatching(data: {
  monitoringWorkers: number;
  monitorFetchLimit: number;
}): boolean {
  if (
    !Number.isFinite(data.monitoringWorkers) ||
    !Number.isFinite(data.monitorFetchLimit)
  ) {
    return false;
  }

  return (
    data.monitoringWorkers > INVERTED_BATCHING_MIN_WORKERS &&
    data.monitorFetchLimit < INVERTED_BATCHING_MAX_FETCH_LIMIT
  );
}

export interface ProbeReplicaDiagnostics {
  instanceId: string;
  hostname: string;
  reportedVersion: string | null;
  // The time the probe read on its own clock as it sent it.
  reportedAt: string;
  /*
   * When OneUptime received it, on OneUptime's clock, and how far the
   * probe's clock was behind OneUptime's then: receivedAt less reportedAt,
   * negative when it is ahead (ProbeClockSkew, #12967).
   * ProbeReplicaDiagnosticsStore sets both as it keeps a snapshot, whatever
   * the probe sent; left out of one kept before they were.
   */
  receivedAt?: string | undefined;
  clockSkewMs?: number | undefined;
  uptimeSeconds: number;
  monitoringWorkers: number;
  monitorFetchLimit: number;
  invertedBatching: boolean;
  /*
   * Whose settings in config.env it is set by, when Docker Compose runs it:
   * GLOBAL_PROBE_2 for probe-2 (readProbeConfigEnvPrefix). Left out
   * otherwise - the Helm chart's probes, a probe run by hand - and by a
   * probe from before it was reported.
   */
  configEnvPrefix?: string | undefined;
  /*
   * How the Helm chart runs it - probes.<name>, and the autoscaler that
   * runs its replicas - when the chart does (ProbeDeployment, #12962). Left
   * out otherwise, and by a probe from before it was reported.
   */
  helmDeployment?: ProbeHelmDeployment | undefined;
  monitorSlotsUsed: number;
  monitorSlotsTotal: number;
  syntheticSlotsUsed: number;
  syntheticSlotsTotal: number;
  syntheticWaiterCount: number;
  syntheticRejectedCount: number;
  devicePollSlotsUsed: number;
  devicePollSlotsTotal: number;
  devicePollSaturated: boolean;
  monitorBatcherQueueSize: number;
  monitorBatcherDroppedCount: number;
  deviceBatcherQueueSize: number;
  deviceBatcherDroppedCount: number;
  eventLoopMaxDriftMs: number;
  rssBytes: number;
  heapUsedBytes: number;
  icmpCapable: boolean;
  icmpError: string | null;
  icmpFallbackActive: boolean;
  playwrightReady: boolean;
  playwrightError: string | null;
  devShmFreeBytes: number | null;
  /*
   * Whether it reaches the internet, and since when it has not (#12957,
   * ProbeEgress). Left out by a replica that has not asked yet, by one that
   * never asks (internetAccessCheckEnabled), and by a probe from before it
   * was reported.
   */
  egress?: ProbeEgress | undefined;
  /*
   * False when it does not check its internet access at all, as
   * PROBE_INTERNET_ACCESS_CHECK_ENABLED=false tells it: it asks no site on
   * the internet, and reports every failed check. Left out otherwise.
   */
  internetAccessCheckEnabled?: boolean | undefined;
}

export enum ProbeReplicaIssueKind {
  InvertedBatching = "inverted_batching",
  IcmpUnavailable = "icmp_unavailable",
  PlaywrightNotReady = "playwright_not_ready",
  LowDevShm = "low_dev_shm",
  SyntheticSaturated = "synthetic_saturated",
  DevicePollSaturated = "device_poll_saturated",
  BatcherDrops = "batcher_drops",
  HighEventLoopDrift = "high_event_loop_drift",
}

export type ProbeReplicaIssueSeverity = "warning" | "critical";

export interface ProbeReplicaIssue {
  kind: ProbeReplicaIssueKind;
  severity: ProbeReplicaIssueSeverity;
  instanceId: string;
  hostname: string;
  summary: string;
  recommendation: string;
}

export interface ProbeReplicaEvaluation {
  replicaCount: number;
  healthyReplicaCount: number;
  unhealthyReplicaCount: number;
  issues: Array<ProbeReplicaIssue>;
  issueCountsByKind: Partial<Record<ProbeReplicaIssueKind, number>>;
}

export interface ProbeFleetProbeDiagnostics {
  probeId: string;
  probeName: string;
  replicas: Array<ProbeReplicaDiagnostics>;
  evaluation: ProbeReplicaEvaluation;
  /*
   * When it failed most of its checks of monitors another probe saw up in
   * the last ten minutes (#12957, ProbeAgreementStore); left out otherwise.
   */
  disagreement?: ProbeDisagreement | undefined;
}

export interface ProbeFleetDiagnosticsSummary {
  probes: Array<ProbeFleetProbeDiagnostics>;
  totalReplicaCount: number;
  unhealthyReplicaCount: number;
  issueCountsByKind: Partial<Record<ProbeReplicaIssueKind, number>>;
}

function readBoundedString(value: unknown, maxLength: number): string | null {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  if (!trimmed) {
    return null;
  }

  return trimmed.length > maxLength ? trimmed.slice(0, maxLength) : trimmed;
}

function readNonNegativeInteger(value: unknown, fallback: number = 0): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return fallback;
  }

  return Math.floor(value);
}

function readNullableNonNegativeInteger(value: unknown): number | null {
  if (value === null || value === undefined) {
    return null;
  }

  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return null;
  }

  return Math.floor(value);
}

function readIsoTimestamp(value: unknown, fallback: Date): string {
  if (typeof value === "string" && value.trim()) {
    const parsed: Date = new Date(value);

    if (!Number.isNaN(parsed.getTime())) {
      return parsed.toISOString();
    }
  }

  return fallback.toISOString();
}

function readOptionalIsoTimestamp(value: unknown): string | null {
  if (typeof value !== "string" || !value.trim()) {
    return null;
  }

  const parsed: Date = new Date(value);

  return Number.isNaN(parsed.getTime()) ? null : parsed.toISOString();
}

/*
 * When OneUptime last heard from a replica, on its own clock: when it
 * received the replica's latest snapshot (receivedAt, #12967), or the time
 * the probe read on its own clock (reportedAt) in a snapshot kept before
 * that was noted. A probe whose clock is behind sends times that look old,
 * so a replica that checked in a moment ago is never taken for one gone
 * quiet. NaN when neither is a time.
 */
export function getReplicaHeardAtMs(replica: ProbeReplicaDiagnostics): number {
  const receivedAtMs: number = replica.receivedAt
    ? new Date(replica.receivedAt).getTime()
    : NaN;

  return Number.isFinite(receivedAtMs)
    ? receivedAtMs
    : new Date(replica.reportedAt).getTime();
}

/*
 * Validates and bounds a replica diagnostics snapshot sent on POST /alive or
 * read back from Valkey. Returns null when the input is not an object or lacks
 * a usable instanceId.
 */
export function parseProbeReplicaDiagnostics(
  raw: unknown,
  now: Date = new Date(),
): ProbeReplicaDiagnostics | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }

  const record: Record<string, unknown> = raw as Record<string, unknown>;
  const instanceId: string | null = readBoundedString(
    record["instanceId"],
    MAX_REPLICA_DIAGNOSTICS_ID_LENGTH,
  );

  if (!instanceId) {
    return null;
  }

  const hostname: string =
    readBoundedString(
      record["hostname"],
      MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH,
    ) || "unknown";

  const monitoringWorkers: number = readNonNegativeInteger(
    record["monitoringWorkers"],
    0,
  );
  const monitorFetchLimit: number = readNonNegativeInteger(
    record["monitorFetchLimit"],
    0,
  );
  const computedInverted: boolean = isInvertedMonitorBatching({
    monitoringWorkers,
    monitorFetchLimit,
  });

  const icmpError: string | null = readBoundedString(
    record["icmpError"],
    MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH,
  );
  const icmpCapable: boolean =
    typeof record["icmpCapable"] === "boolean"
      ? record["icmpCapable"]
      : !icmpError;
  const icmpFallbackActive: boolean =
    typeof record["icmpFallbackActive"] === "boolean"
      ? record["icmpFallbackActive"]
      : false;

  const playwrightError: string | null = readBoundedString(
    record["playwrightError"],
    MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH,
  );
  const playwrightReady: boolean =
    typeof record["playwrightReady"] === "boolean"
      ? record["playwrightReady"]
      : !playwrightError;

  const configEnvPrefix: string | null = readProbeConfigEnvPrefix(
    record["configEnvPrefix"],
  );
  const helmDeployment: ProbeHelmDeployment | null = readProbeHelmDeployment(
    record["helmDeployment"],
  );
  const receivedAt: string | null = readOptionalIsoTimestamp(
    record["receivedAt"],
  );
  const clockSkewMs: number | null = ProbeClockSkewUtil.readSkewMs(
    record["clockSkewMs"],
  );
  const egress: ProbeEgress | null = ProbeEgressUtil.read(record["egress"]);

  return {
    instanceId,
    hostname,
    reportedVersion: readBoundedString(
      record["reportedVersion"],
      MAX_REPLICA_DIAGNOSTICS_VERSION_LENGTH,
    ),
    reportedAt: readIsoTimestamp(record["reportedAt"], now),
    ...(receivedAt ? { receivedAt: receivedAt } : {}),
    ...(clockSkewMs !== null ? { clockSkewMs: clockSkewMs } : {}),
    uptimeSeconds: readNonNegativeInteger(record["uptimeSeconds"], 0),
    monitoringWorkers,
    monitorFetchLimit,
    invertedBatching:
      typeof record["invertedBatching"] === "boolean"
        ? record["invertedBatching"] || computedInverted
        : computedInverted,
    ...(configEnvPrefix ? { configEnvPrefix: configEnvPrefix } : {}),
    ...(helmDeployment ? { helmDeployment: helmDeployment } : {}),
    monitorSlotsUsed: readNonNegativeInteger(record["monitorSlotsUsed"], 0),
    monitorSlotsTotal: readNonNegativeInteger(record["monitorSlotsTotal"], 0),
    syntheticSlotsUsed: readNonNegativeInteger(record["syntheticSlotsUsed"], 0),
    syntheticSlotsTotal: readNonNegativeInteger(
      record["syntheticSlotsTotal"],
      0,
    ),
    syntheticWaiterCount: readNonNegativeInteger(
      record["syntheticWaiterCount"],
      0,
    ),
    syntheticRejectedCount: readNonNegativeInteger(
      record["syntheticRejectedCount"],
      0,
    ),
    devicePollSlotsUsed: readNonNegativeInteger(
      record["devicePollSlotsUsed"],
      0,
    ),
    devicePollSlotsTotal: readNonNegativeInteger(
      record["devicePollSlotsTotal"],
      0,
    ),
    devicePollSaturated: Boolean(record["devicePollSaturated"]),
    monitorBatcherQueueSize: readNonNegativeInteger(
      record["monitorBatcherQueueSize"],
      0,
    ),
    monitorBatcherDroppedCount: readNonNegativeInteger(
      record["monitorBatcherDroppedCount"],
      0,
    ),
    deviceBatcherQueueSize: readNonNegativeInteger(
      record["deviceBatcherQueueSize"],
      0,
    ),
    deviceBatcherDroppedCount: readNonNegativeInteger(
      record["deviceBatcherDroppedCount"],
      0,
    ),
    eventLoopMaxDriftMs: readNonNegativeInteger(
      record["eventLoopMaxDriftMs"],
      0,
    ),
    rssBytes: readNonNegativeInteger(record["rssBytes"], 0),
    heapUsedBytes: readNonNegativeInteger(record["heapUsedBytes"], 0),
    icmpCapable,
    icmpError,
    icmpFallbackActive,
    playwrightReady,
    playwrightError,
    devShmFreeBytes: readNullableNonNegativeInteger(record["devShmFreeBytes"]),
    ...(egress ? { egress: egress } : {}),
    ...(record["internetAccessCheckEnabled"] === false
      ? { internetAccessCheckEnabled: false }
      : {}),
  };
}

/*
 * Whose settings a probe's copies heard from within `withinMs` of `now` are
 * set by (configEnvPrefix): the one they all report. Null when none was
 * heard from, or when one reports none or another - a copy run by hand
 * beside probe-2's, one from before it was reported - since a fix names a
 * probe's own setting only when it is the one every copy is set by.
 */
export function getProbeConfigEnvPrefix(data: {
  replicas: ReadonlyArray<ProbeReplicaDiagnostics>;
  now: Date;
  withinMs: number;
}): string | null {
  let prefix: string | null = null;

  for (const replica of data.replicas) {
    const heardAtMs: number = getReplicaHeardAtMs(replica);

    if (
      !Number.isFinite(heardAtMs) ||
      data.now.getTime() - heardAtMs > data.withinMs
    ) {
      continue;
    }

    const replicaPrefix: string | null = readProbeConfigEnvPrefix(
      replica.configEnvPrefix,
    );

    if (!replicaPrefix || (prefix !== null && replicaPrefix !== prefix)) {
      return null;
    }

    prefix = replicaPrefix;
  }

  return prefix;
}

/*
 * How the Helm chart runs a probe whose copies were heard from within
 * `withinMs` of `now` (helmDeployment, #12962), and how many copies those
 * are: null when none was heard from, so OneUptime cannot tell. `helm` is
 * null when one says none or another - a probe Docker Compose runs, one
 * run by hand, one from before it was reported - since advice names the
 * chart's values only when every copy is the chart's, alike.
 */
export function getProbeHelmDeployment(data: {
  replicas: ReadonlyArray<ProbeReplicaDiagnostics>;
  now: Date;
  withinMs: number;
}): { helm: ProbeHelmDeployment | null; running: number } | null {
  const heardFrom: Set<string> = new Set<string>();
  let helm: ProbeHelmDeployment | null = null;
  let isAlike: boolean = true;

  for (const replica of data.replicas) {
    const heardAtMs: number = getReplicaHeardAtMs(replica);

    if (
      !Number.isFinite(heardAtMs) ||
      data.now.getTime() - heardAtMs > data.withinMs
    ) {
      continue;
    }

    const replicaHelm: ProbeHelmDeployment | null = readProbeHelmDeployment(
      replica.helmDeployment,
    );

    if (
      !replicaHelm ||
      (heardFrom.size > 0 &&
        (!helm || !isSameProbeHelmDeployment(helm, replicaHelm)))
    ) {
      isAlike = false;
    }

    if (heardFrom.size === 0) {
      helm = replicaHelm;
    }

    heardFrom.add(replica.instanceId);
  }

  if (heardFrom.size === 0) {
    return null;
  }

  return { helm: isAlike ? helm : null, running: heardFrom.size };
}

function formatMiB(bytes: number): string {
  return `${Math.round(bytes / (1024 * 1024))}\u00A0MiB`;
}

/*
 * Evaluates a set of probe replica diagnostics snapshots and summarizes every
 * unhealthy replica by issue kind so Admin Health Doctor (#12025) and Support
 * Bundle can consume probe self-diagnostics in a single call.
 */
export function evaluateProbeReplicaDiagnostics(
  replicas: ReadonlyArray<ProbeReplicaDiagnostics>,
): ProbeReplicaEvaluation {
  const issues: Array<ProbeReplicaIssue> = [];
  const issueCountsByKind: Partial<Record<ProbeReplicaIssueKind, number>> = {};
  const unhealthyInstanceIds: Set<string> = new Set<string>();

  const recordIssue: (issue: ProbeReplicaIssue) => void = (
    issue: ProbeReplicaIssue,
  ): void => {
    issues.push(issue);
    unhealthyInstanceIds.add(issue.instanceId);
    issueCountsByKind[issue.kind] = (issueCountsByKind[issue.kind] || 0) + 1;
  };

  for (const replica of replicas) {
    const inverted: boolean =
      replica.invertedBatching ||
      isInvertedMonitorBatching({
        monitoringWorkers: replica.monitoringWorkers,
        monitorFetchLimit: replica.monitorFetchLimit,
      });

    if (inverted) {
      recordIssue({
        kind: ProbeReplicaIssueKind.InvertedBatching,
        severity: "warning",
        instanceId: replica.instanceId,
        hostname: replica.hostname,
        summary: `Replica ${replica.hostname} uses inverted monitor batching (PROBE_MONITORING_WORKERS=${replica.monitoringWorkers}, PROBE_MONITOR_FETCH_LIMIT=${replica.monitorFetchLimit}), amplifying HTTP and Postgres claim queries.`,
        recommendation:
          "Raise PROBE_MONITOR_FETCH_LIMIT (for example 50) and lower PROBE_MONITORING_WORKERS (for example 5-10) to keep the same throughput with far fewer claim queries.",
      });
    }

    if (
      !replica.icmpCapable ||
      replica.icmpFallbackActive ||
      Boolean(replica.icmpError)
    ) {
      const detail: string = replica.icmpError ? `: ${replica.icmpError}` : ".";
      const fallbackNote: string = replica.icmpFallbackActive
        ? " Ping monitors are currently downgraded to TCP port 80 checks."
        : "";

      recordIssue({
        kind: ProbeReplicaIssueKind.IcmpUnavailable,
        severity: "warning",
        instanceId: replica.instanceId,
        hostname: replica.hostname,
        summary: `Replica ${replica.hostname} cannot run native ICMP ping checks${detail}${fallbackNote}`,
        recommendation:
          "Grant CAP_NET_RAW (or configure net.ipv4.ping_group_range) and verify iputils-ping and outbound ICMP are allowed on the probe host.",
      });
    }

    if (!replica.playwrightReady || Boolean(replica.playwrightError)) {
      const detail: string = replica.playwrightError
        ? `: ${replica.playwrightError}`
        : ".";

      recordIssue({
        kind: ProbeReplicaIssueKind.PlaywrightNotReady,
        severity: "warning",
        instanceId: replica.instanceId,
        hostname: replica.hostname,
        summary: `Replica ${replica.hostname} Playwright browser runtime is not ready${detail}`,
        recommendation:
          "Start the oneuptime/browser-runner container beside the probe, and set PROBE_BROWSER_RUNNER_URL on the probe to its address.",
      });
    }

    if (
      replica.devShmFreeBytes !== null &&
      replica.devShmFreeBytes < PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES
    ) {
      recordIssue({
        kind: ProbeReplicaIssueKind.LowDevShm,
        severity: "warning",
        instanceId: replica.instanceId,
        hostname: replica.hostname,
        summary: `Replica ${replica.hostname} has only ${formatMiB(replica.devShmFreeBytes)} free in /dev/shm (minimum recommended: ${formatMiB(PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES)}), which can crash Chromium synthetic monitors.`,
        recommendation:
          "Increase /dev/shm to at least 256 MiB (Docker shm_size: 256m or a Kubernetes Memory-backed emptyDir volume on /dev/shm).",
      });
    }

    const syntheticSaturated: boolean =
      replica.syntheticRejectedCount > 0 ||
      (replica.syntheticSlotsTotal > 0 &&
        replica.syntheticSlotsUsed >= replica.syntheticSlotsTotal &&
        replica.syntheticWaiterCount > 0);

    if (syntheticSaturated) {
      recordIssue({
        kind: ProbeReplicaIssueKind.SyntheticSaturated,
        severity: replica.syntheticRejectedCount > 0 ? "critical" : "warning",
        instanceId: replica.instanceId,
        hostname: replica.hostname,
        summary: `Replica ${replica.hostname} synthetic lane is saturated (${replica.syntheticSlotsUsed}/${replica.syntheticSlotsTotal} running, ${replica.syntheticWaiterCount} waiting, ${replica.syntheticRejectedCount} rejected).`,
        /*
         * More memory first (#12515): a probe with a memory limit runs as
         * many synthetic checks at once as fit it (#12132), so a higher
         * PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY there gives each check
         * less memory. The replica does not report whether it has a limit.
         */
        recommendation:
          "Give the probe more memory, or scale probe replicas. A probe without a memory limit can also raise PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY and PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE.",
      });
    }

    if (replica.devicePollSaturated) {
      recordIssue({
        kind: ProbeReplicaIssueKind.DevicePollSaturated,
        severity: "warning",
        instanceId: replica.instanceId,
        hostname: replica.hostname,
        summary: `Replica ${replica.hostname} network-device poll slots are saturated (${replica.devicePollSlotsUsed}/${replica.devicePollSlotsTotal} in use).`,
        recommendation:
          "Raise PROBE_NETWORK_DEVICE_POLL_CONCURRENCY or add probe replicas to keep network-device polls on schedule.",
      });
    }

    if (
      replica.monitorBatcherDroppedCount > 0 ||
      replica.deviceBatcherDroppedCount > 0
    ) {
      recordIssue({
        kind: ProbeReplicaIssueKind.BatcherDrops,
        severity: "critical",
        instanceId: replica.instanceId,
        hostname: replica.hostname,
        summary: `Replica ${replica.hostname} dropped ingest reports (monitor drops: ${replica.monitorBatcherDroppedCount}, queue: ${replica.monitorBatcherQueueSize}; device drops: ${replica.deviceBatcherDroppedCount}, queue: ${replica.deviceBatcherQueueSize}).`,
        recommendation:
          "Check Probe-to-App connectivity, App ingest capacity, and whether the MonitorIngest queue is behind (Admin Dashboard > Health).",
      });
    }

    if (
      replica.eventLoopMaxDriftMs >=
      PROBE_REPLICA_DIAGNOSTICS_HIGH_EVENT_LOOP_DRIFT_MS
    ) {
      recordIssue({
        kind: ProbeReplicaIssueKind.HighEventLoopDrift,
        severity: "warning",
        instanceId: replica.instanceId,
        hostname: replica.hostname,
        summary: `Replica ${replica.hostname} experienced ${replica.eventLoopMaxDriftMs}ms max event-loop drift, risking heartbeat and monitor timeouts.`,
        recommendation:
          "Give the probe more CPU headroom or reduce concurrent heavy checks per replica.",
      });
    }
  }

  const replicaCount: number = replicas.length;
  const unhealthyReplicaCount: number = unhealthyInstanceIds.size;

  return {
    replicaCount,
    healthyReplicaCount: Math.max(0, replicaCount - unhealthyReplicaCount),
    unhealthyReplicaCount,
    issues,
    issueCountsByKind,
  };
}
