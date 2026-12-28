/*
 * Optional per-probe pending-work hints returned in POST /alive responses
 * (#11745). Allows idle probes to skip redundant 10s/1m/5m auxiliary feature
 * polls when no work is queued for them, while remaining 100% backward
 * compatible: when omitted by an older server (or when a feature key is
 * absent), probes poll normally.
 */

export const PROBE_PENDING_WORK_FIELD: string = "pendingWork";

/*
 * Beside the hints, from servers since #12300: for each feature with no
 * work now, in how many milliseconds its next work comes due - a device's
 * next poll, a vCenter's next collection. The probe polls the feature then,
 * not only at its fallback poll. Counted from when the server answered, so
 * the probe's clock and the server's need not agree. Older probes ignore it.
 */
export const PROBE_PENDING_WORK_DUE_IN_FIELD: string = "pendingWorkDueInMs";

// The furthest ahead a due time is passed on: a day.
export const MAX_PROBE_PENDING_WORK_DUE_IN_MS: number = 24 * 60 * 60 * 1000;

/*
 * Beside the hints, from servers since #12300: how often, in milliseconds,
 * the probe may ask PROBE_PENDING_WORK_REFRESH_ROUTE for them between
 * heartbeats. That route answers what /alive does - the hints and the due
 * times - from Redis alone, so work created from the dashboard reaches an
 * idle probe in seconds, not at its next heartbeat. A probe that is not
 * told does not ask: an older server has no such route.
 */
export const PROBE_PENDING_WORK_REFRESH_FIELD: string =
  "pendingWorkRefreshInMs";
export const PROBE_PENDING_WORK_REFRESH_ROUTE: string = "/probe/pending-work";
// What servers say: every 10 seconds, the cadence of the probe's work jobs.
export const PROBE_PENDING_WORK_REFRESH_INTERVAL_MS: number = 10 * 1000;
// What a probe asks at most and at least often, whatever it is told.
export const MIN_PROBE_PENDING_WORK_REFRESH_MS: number = 5 * 1000;
export const MAX_PROBE_PENDING_WORK_REFRESH_MS: number = 10 * 60 * 1000;

export enum ProbePendingWorkFeature {
  MonitorTests = "monitorTests",
  VMware = "vmware",
  XcpNg = "xcpNg",
  StorageArray = "storageArray",
  HostCollection = "hostCollection",
  OpenStackWork = "openStackWork",
  OpenStackChecks = "openStackChecks",
  NetworkDeviceDiagnostics = "networkDeviceDiagnostics",
  PacketCaptures = "packetCaptures",
  DiscoveryScans = "discoveryScans",
  NetworkDevices = "networkDevices",
  DataSecurity = "dataSecurity",
  DataObservability = "dataObservability",
  /*
   * The probe's monitors (#12311): a poll of /monitor/list. Its hint says
   * whether monitors may be waiting; when the next one comes due, the
   * answer to the poll says itself (ProbeMonitorsDue).
   */
  Monitors = "monitors",
}

export const ALL_PROBE_PENDING_WORK_FEATURES: ReadonlyArray<ProbePendingWorkFeature> =
  Object.values(ProbePendingWorkFeature);

const VALID_FEATURE_SET: ReadonlySet<string> = new Set<string>(
  ALL_PROBE_PENDING_WORK_FEATURES,
);

export type ProbePendingWorkFlags = Partial<
  Record<ProbePendingWorkFeature, boolean>
>;

// Per feature: milliseconds until its next work comes due.
export type ProbePendingWorkDueIn = Partial<
  Record<ProbePendingWorkFeature, number>
>;

export default class ProbePendingWorkUtil {
  public static isFeature(value: unknown): value is ProbePendingWorkFeature {
    return typeof value === "string" && VALID_FEATURE_SET.has(value);
  }

  /*
   * Reads a pendingWork map from a wire payload (e.g. POST /alive response).
   * Returns null when absent or malformed so callers fail open and poll
   * normally against older servers.
   */
  public static parse(raw: unknown): ProbePendingWorkFlags | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const record: Record<string, unknown> = raw as Record<string, unknown>;
    const parsed: ProbePendingWorkFlags = {};
    let count: number = 0;

    for (const [key, value] of Object.entries(record)) {
      if (ProbePendingWorkUtil.isFeature(key) && typeof value === "boolean") {
        parsed[key] = value;
        count++;
      }
    }

    return count > 0 ? parsed : null;
  }

  public static extractFromAliveResponse(
    responseData: unknown,
  ): ProbePendingWorkFlags | null {
    if (
      !responseData ||
      typeof responseData !== "object" ||
      Array.isArray(responseData)
    ) {
      return null;
    }

    return ProbePendingWorkUtil.parse(
      (responseData as Record<string, unknown>)[PROBE_PENDING_WORK_FIELD],
    );
  }

  /*
   * Reads a pendingWorkDueInMs map: whole milliseconds, none below 0 or
   * past MAX_PROBE_PENDING_WORK_DUE_IN_MS. Null when absent or malformed -
   * an older server sends none, and the probe keeps its fallback polls.
   */
  public static parseDueIn(raw: unknown): ProbePendingWorkDueIn | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const parsed: ProbePendingWorkDueIn = {};
    let count: number = 0;

    for (const [key, value] of Object.entries(raw as Record<string, unknown>)) {
      if (
        ProbePendingWorkUtil.isFeature(key) &&
        typeof value === "number" &&
        Number.isFinite(value)
      ) {
        parsed[key] = Math.min(
          Math.max(0, Math.floor(value)),
          MAX_PROBE_PENDING_WORK_DUE_IN_MS,
        );
        count++;
      }
    }

    return count > 0 ? parsed : null;
  }

  /*
   * How often the answer says to ask PROBE_PENDING_WORK_REFRESH_ROUTE, held
   * between MIN_ and MAX_PROBE_PENDING_WORK_REFRESH_MS; null when it says
   * nothing usable - an older server - and the probe does not ask.
   */
  public static extractRefreshInMsFromAliveResponse(
    responseData: unknown,
  ): number | null {
    if (
      !responseData ||
      typeof responseData !== "object" ||
      Array.isArray(responseData)
    ) {
      return null;
    }

    const value: unknown = (responseData as Record<string, unknown>)[
      PROBE_PENDING_WORK_REFRESH_FIELD
    ];

    if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
      return null;
    }

    return Math.min(
      Math.max(MIN_PROBE_PENDING_WORK_REFRESH_MS, Math.floor(value)),
      MAX_PROBE_PENDING_WORK_REFRESH_MS,
    );
  }

  public static extractDueInFromAliveResponse(
    responseData: unknown,
  ): ProbePendingWorkDueIn | null {
    if (
      !responseData ||
      typeof responseData !== "object" ||
      Array.isArray(responseData)
    ) {
      return null;
    }

    return ProbePendingWorkUtil.parseDueIn(
      (responseData as Record<string, unknown>)[
        PROBE_PENDING_WORK_DUE_IN_FIELD
      ],
    );
  }
}
